import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export type ImageFormat = 'png' | 'jpg' | 'webp' | 'avif';
export type VideoFormat = 'h264' | 'h265' | 'vp9' | 'av1';
export type Settings = {
  destDir: string;
  parallel: number;
  optimizePng: boolean;
  reencodeVideo: boolean;
  videoCrf: number;
  imageFormat: ImageFormat;
  videoFormat: VideoFormat;
  imageQuality: number;
};
export type FormatChoice = { imageFormat?: ImageFormat; videoFormat?: VideoFormat };
export type JobRequest =
  | ({ kind: 'google'; query: string; limit: number } & FormatChoice)
  | ({ kind: 'xLikes'; limit: number } & FormatChoice)
  | ({ kind: 'redditSaved'; limit: number } & FormatChoice);
export type JobStatus = 'queued' | 'running' | 'done' | 'error' | 'cancelled';
export type JobInfo = {
  id: string;
  label: string;
  status: JobStatus;
  found: number;
  saved: number;
  skipped: number;
  failed: number;
  limit: number;
  error: string | null;
};
export type JobLog = { level: 'info' | 'warn' | 'error'; message: string; ts: number };
export type MediaSaved = {
  path: string;
  kind: 'image' | 'video';
  width: number | null;
  height: number | null;
};
type FfmpegStatus = { available: boolean; path: string | null; version: string | null };
type AccountInfo = { connected: boolean; username: string | null };
export type AccountStatus = { x: AccountInfo; reddit: AccountInfo };
export type Provider = 'x' | 'reddit';

export const inTauri = (): boolean =>
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/** Message d'erreur lisible depuis une valeur rejetée par invoke. */
export function errMsg(e: unknown): string {
  if (typeof e === 'string') return e;
  if (e instanceof Error) return e.message;
  return String(e);
}

export const getSettings = () => invoke<Settings>('get_settings');
export const saveSettings = (settings: Settings) => invoke<Settings>('save_settings', { settings });
export const queueAdd = (request: JobRequest) => invoke<JobInfo>('queue_add', { request });
export const queueList = () => invoke<JobInfo[]>('queue_list');
export const queueCancel = (id: string) => invoke<null>('queue_cancel', { id });
export const queueClearFinished = () => invoke<null>('queue_clear_finished');
export const recentMedia = (limit: number) => invoke<MediaSaved[]>('recent_media', { limit });
export const ffmpegStatus = () => invoke<FfmpegStatus>('ffmpeg_status');
export const accountStatus = () => invoke<AccountStatus>('account_status');
export const accountLogin = (provider: Provider) => invoke<AccountStatus>('account_login', { provider });
export const accountLogout = (provider: Provider) => invoke<AccountStatus>('account_logout', { provider });

export const onJobUpdate = (cb: (j: JobInfo) => void): Promise<UnlistenFn> =>
  listen<JobInfo>('job-update', (e) => cb(e.payload));
export const onJobLog = (cb: (l: JobLog) => void): Promise<UnlistenFn> =>
  listen<JobLog>('job-log', (e) => cb(e.payload));
export const onMediaSaved = (cb: (m: MediaSaved) => void): Promise<UnlistenFn> =>
  listen<MediaSaved>('media-saved', (e) => cb(e.payload));
export const onAccountChanged = (cb: (a: AccountStatus) => void): Promise<UnlistenFn> =>
  listen<AccountStatus>('account-changed', (e) => cb(e.payload));

export type UpdateInfo = {
  current: string;
  latest: string | null;
  available: boolean;
  url: string | null;
};
type UpdateProgress = { downloaded: number; total: number | null };

export const appCheckUpdate = () => invoke<UpdateInfo>('app_check_update');
export const appInstallUpdate = () => invoke<null>('app_install_update');
export const appUninstall = () => invoke<null>('app_uninstall');
export const onUpdateProgress = (cb: (p: UpdateProgress) => void): Promise<UnlistenFn> =>
  listen<UpdateProgress>('app-update-progress', (e) => cb(e.payload));
