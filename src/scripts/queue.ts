import { queueCancel, queueClearFinished, queueList, onJobUpdate, onJobLog, errMsg, type JobInfo, type JobLog, type JobStatus } from './api';
import { toast } from './toast';
import { state } from './state';
import { $ } from './dom';

const MAX_LOG = 300;
const jobs = new Map<string, JobInfo>();
const cards = new Map<string, Card>();

const STATUS: Record<JobStatus, { label: string; cls: string }> = {
  queued: { label: 'En attente', cls: 'bg-fg/5 text-muted' },
  running: { label: 'En cours', cls: 'bg-fg/10 text-fg' },
  done: { label: 'Terminé', cls: 'bg-success/15 text-success' },
  error: { label: 'Erreur', cls: 'bg-danger/15 text-danger' },
  cancelled: { label: 'Annulé', cls: 'bg-warning/15 text-warning' },
};

const isActive = (s: JobStatus) => s === 'queued' || s === 'running';

const stat = (label: string, key: string) =>
  `<div class="flex flex-col"><span class="text-[10px] uppercase tracking-wide text-muted">${label}</span><span data-ref="${key}"></span></div>`;

// Squelette sans aucune donnée : elles sont écrites ensuite via textContent.
const CARD_HTML = `
    <div class="flex items-start justify-between gap-2">
      <div class="min-w-0 flex-1">
        <div data-ref="label" class="truncate font-medium"></div>
        <div class="mt-1 flex items-center gap-2">
          <span data-ref="status"></span>
          <span data-ref="progress" class="text-xs text-muted tabular-nums"></span>
        </div>
      </div>
      <button data-ref="cancel" type="button" class="rounded-md p-1 text-muted transition-colors hover:bg-danger/10 hover:text-danger" title="Annuler" aria-label="Annuler">
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M18 6 6 18M6 6l12 12"/></svg></button>
    </div>
    <div class="relative h-1.5 overflow-hidden rounded-full bg-fg/10"><div data-ref="bar"></div></div>
    <div class="grid grid-cols-4 gap-2 text-xs">
      ${stat('Trouvés', 'found')}${stat('Enreg.', 'saved')}${stat('Ignorés', 'skipped')}${stat('Échecs', 'failed')}
    </div>
    <div data-ref="error" class="rounded-md bg-danger/10 px-2 py-1 text-xs text-danger"></div>`;

const REFS = ['label', 'status', 'progress', 'cancel', 'bar', 'found', 'saved', 'skipped', 'failed', 'error'] as const;
type Card = { root: HTMLElement } & Record<(typeof REFS)[number], HTMLElement>;

/** N'écrit dans le DOM que si la valeur change. */
function setText(el: HTMLElement, text: string): void {
  if (el.textContent !== text) el.textContent = text;
}

function setClass(el: HTMLElement, cls: string): void {
  if (el.className !== cls) el.className = cls;
}

function createCard(id: string): Card {
  const root = document.createElement('div');
  root.className = 'panel flex flex-col gap-2.5 !p-3.5';
  root.innerHTML = CARD_HTML;
  const refs = REFS.map((k) => [k, root.querySelector<HTMLElement>(`[data-ref="${k}"]`)!] as const);
  const card = Object.fromEntries([['root', root] as const, ...refs]) as Card;
  card.cancel.addEventListener('click', async () => {
    try {
      await queueCancel(id);
    } catch (e) {
      toast(errMsg(e), 'err');
    }
  });
  $('queue-list').appendChild(root);
  return card;
}

function renderCard(j: JobInfo): void {
  let c = cards.get(j.id);
  if (!c) {
    c = createCard(j.id);
    cards.set(j.id, c);
  }
  const st = STATUS[j.status];
  setText(c.label, j.label);
  if (c.label.title !== j.label) c.label.title = j.label;
  setClass(c.status, `pill ${st.cls}`);
  setText(c.status, st.label);
  setText(c.progress, j.limit > 0 ? `${j.saved} / ${j.limit}` : `${j.saved}`);
  c.cancel.hidden = !isActive(j.status);

  // La classe n'est réécrite qu'au changement d'état : l'animation indéterminée ne redémarre pas.
  if (j.limit > 0) {
    setClass(c.bar, 'h-full rounded-full bg-fg transition-[width] duration-200');
    const width = `${Math.min(100, Math.round((j.saved / j.limit) * 100))}%`;
    if (c.bar.style.width !== width) c.bar.style.width = width;
  } else if (j.status === 'running') {
    setClass(c.bar, 'animate-indeterminate absolute inset-y-0 w-2/5 rounded-full bg-fg');
  } else {
    setClass(c.bar, `h-full rounded-full ${j.status === 'done' ? 'bg-success' : 'bg-border'} w-full`);
  }

  const values = { found: 'text-fg', saved: 'text-success', skipped: 'text-muted', failed: j.failed ? 'text-danger' : 'text-muted' };
  for (const k of ['found', 'saved', 'skipped', 'failed'] as const) {
    setClass(c[k], `font-medium tabular-nums ${values[k]}`);
    setText(c[k], String(j[k]));
  }
  setText(c.error, j.error ?? '');
  c.error.hidden = !j.error;
}

/** Bouton « Vider terminés » et état vide. */
function renderSummary(): void {
  $<HTMLButtonElement>('queue-clear').disabled = ![...jobs.values()].some((j) => !isActive(j.status));
  $('queue-empty').hidden = jobs.size > 0;
}

function renderAll(): void {
  // Supprime les cartes dont le job n'existe plus
  for (const [id, c] of cards) {
    if (!jobs.has(id)) {
      c.root.remove();
      cards.delete(id);
    }
  }
  for (const j of jobs.values()) renderCard(j);
  renderSummary();
}

let lastStatus = new Map<string, JobStatus>();

function onUpdate(j: JobInfo): void {
  const prev = lastStatus.get(j.id);
  lastStatus.set(j.id, j.status);
  jobs.set(j.id, j);
  renderCard(j);
  renderSummary();
  if (prev && prev !== j.status) {
    if (j.status === 'done') toast(`${j.label} : ${j.saved} média(s) enregistré(s)`, 'ok');
    else if (j.status === 'error') toast(`${j.label} : ${j.error ?? 'erreur'}`, 'err', 7000);
  }
}

const LEVEL_CLS: Record<JobLog['level'], string> = { info: 'text-muted', warn: 'text-warning', error: 'text-danger' };

function addLog(l: JobLog): void {
  const box = $('log-list');
  const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 24;
  const row = document.createElement('div');
  row.className = `${LEVEL_CLS[l.level] ?? 'text-muted'} break-words`;
  const t = new Date(l.ts).toLocaleTimeString('fr-FR');
  const ts = document.createElement('span');
  ts.className = 'mr-2 text-muted/60';
  ts.textContent = t;
  row.append(ts, document.createTextNode(l.message));
  box.appendChild(row);
  while (box.childElementCount > MAX_LOG) box.firstElementChild!.remove();
  if (atBottom) box.scrollTop = box.scrollHeight;
}

export async function initQueue(): Promise<void> {
  $('queue-clear').addEventListener('click', async () => {
    try {
      await queueClearFinished();
      const list = await queueList();
      jobs.clear();
      lastStatus = new Map();
      list.forEach((j) => {
        jobs.set(j.id, j);
        lastStatus.set(j.id, j.status);
      });
      renderAll();
    } catch (e) {
      toast(errMsg(e), 'err');
    }
  });
  $('log-clear').addEventListener('click', () => ($('log-list').textContent = ''));
  renderAll();
  if (!state.tauri) return;
  await onJobUpdate(onUpdate);
  await onJobLog(addLog);
  try {
    const list = await queueList();
    list.forEach((j) => {
      jobs.set(j.id, j);
      lastStatus.set(j.id, j.status);
    });
    renderAll();
  } catch (e) {
    toast(errMsg(e), 'err');
  }
}
