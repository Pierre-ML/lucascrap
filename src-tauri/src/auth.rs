//! Comptes X / Reddit : connexion via une fenêtre webview intégrée, cookies
//! stockés chiffrés (AES-256-GCM) dans `<app_data_dir>/sessions.bin`.
//! La clé est conservée dans le trousseau OS (repli : `session.key`).
//! Aucune valeur de cookie n'est jamais loguée.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit};
use anyhow::{Context, Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::settings::write_atomic;
use crate::sources::{USER_AGENT, now_ms, reddit, x};

// Identifiant hérité de l'ancien nom (Media Downloader) : ne pas changer, sinon les sessions sont perdues.
const KEYRING_SERVICE: &str = "com.mediadownloader.app";
const KEYRING_USER: &str = "session-key";
const KEY_FILE: &str = "session.key";
const POLL_INTERVAL: Duration = Duration::from_millis(1500);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

// ── Types publics ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    X,
    Reddit,
}

impl Provider {
    fn login_label(self) -> &'static str {
        match self {
            Provider::X => "login-x",
            Provider::Reddit => "login-reddit",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub cookies: Vec<SessionCookie>,
    pub username: Option<String>,
    pub user_id: Option<String>,
    pub saved_at: i64,
}

impl Session {
    /// Valeur du cookie `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.cookies
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.value.as_str())
    }

    /// En-tête Cookie : `a=1; b=2`.
    pub fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub connected: bool,
    pub username: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub x: AccountInfo,
    pub reddit: AccountInfo,
}

// ── Stockage chiffré ────────────────────────────────────────────────────────

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    x: Option<Session>,
    #[serde(default)]
    reddit: Option<Session>,
}

impl Store {
    fn get(&self, p: Provider) -> Option<&Session> {
        match p {
            Provider::X => self.x.as_ref(),
            Provider::Reddit => self.reddit.as_ref(),
        }
    }
    fn set(&mut self, p: Provider, s: Option<Session>) {
        match p {
            Provider::X => self.x = s,
            Provider::Reddit => self.reddit = s,
        }
    }
    fn status(&self) -> AccountStatus {
        fn info(s: Option<&Session>) -> AccountInfo {
            AccountInfo {
                connected: s.is_some(),
                username: s.and_then(|s| s.username.clone()),
            }
        }
        AccountStatus {
            x: info(self.x.as_ref()),
            reddit: info(self.reddit.as_ref()),
        }
    }
}

/// Sérialise les cycles lecture-modification-écriture du fichier.
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn data_dir(app: &AppHandle) -> Result<PathBuf> {
    let dir = app
        .path()
        .app_data_dir()
        .context("dossier de données introuvable")?;
    std::fs::create_dir_all(&dir).context("création du dossier de données")?;
    Ok(dir)
}

fn decode_key(b64: &str) -> Option<[u8; 32]> {
    let bytes = B64.decode(b64.trim()).ok()?;
    <[u8; 32]>::try_from(bytes.as_slice()).ok()
}

fn read_key_file(dir: &Path) -> Option<[u8; 32]> {
    decode_key(&std::fs::read_to_string(dir.join(KEY_FILE)).ok()?)
}

fn key_from_file(dir: &Path) -> Result<[u8; 32]> {
    if let Some(k) = read_key_file(dir) {
        return Ok(k);
    }
    let key: [u8; 32] = rand::random();
    write_atomic(&dir.join(KEY_FILE), B64.encode(key).as_bytes()).context("écriture de la clé")?;
    Ok(key)
}

/// Clé AES : trousseau OS en priorité, sinon fichier `session.key`.
fn load_or_create_key(dir: &Path) -> Result<[u8; 32]> {
    let entry = match keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[auth] trousseau indisponible ({e}) : repli sur session.key");
            return key_from_file(dir);
        }
    };
    match entry.get_password() {
        Ok(s) => {
            if let Some(k) = decode_key(&s) {
                return Ok(k);
            }
            eprintln!("[auth] clé du trousseau invalide : régénération");
        }
        Err(keyring::Error::NoEntry) => {}
        Err(e) => {
            eprintln!("[auth] lecture du trousseau impossible ({e}) : repli sur session.key");
            return key_from_file(dir);
        }
    }
    // Trousseau vide : reprend la clé d'un ancien repli, sinon les sessions seraient perdues
    let key = read_key_file(dir).unwrap_or_else(rand::random);
    match entry.set_password(&B64.encode(key)) {
        Ok(()) => Ok(key),
        Err(e) => {
            eprintln!("[auth] écriture du trousseau impossible ({e}) : repli sur session.key");
            key_from_file(dir)
        }
    }
}

/// Format de sessions.bin : nonce (12 octets) + texte chiffré AES-256-GCM (tag inclus).
fn encrypt(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>> {
    let nonce: [u8; 12] = rand::random();
    let ct = Aes256Gcm::new(key.into())
        .encrypt(&nonce.into(), plain)
        .map_err(|_| anyhow!("échec du chiffrement"))?;
    Ok([&nonce[..], &ct].concat())
}

fn decrypt(key: &[u8; 32], blob: &[u8]) -> Option<Vec<u8>> {
    let (nonce, ct) = blob.split_first_chunk::<12>()?;
    Aes256Gcm::new(key.into()).decrypt(nonce.into(), ct).ok()
}

fn read_store(app: &AppHandle) -> Result<Store> {
    let dir = data_dir(app)?;
    let path = dir.join("sessions.bin");
    let blob = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => return Err(e).context("lecture de sessions.bin"),
    };
    match decrypt(&load_or_create_key(&dir)?, &blob) {
        Some(plain) => match serde_json::from_slice::<Store>(&plain) {
            Ok(s) => Ok(s),
            Err(e) => {
                eprintln!("[auth] sessions.bin illisible ({e}) : ignoré");
                Ok(Store::default())
            }
        },
        None => {
            eprintln!(
                "[auth] déchiffrement impossible (clé changée ou fichier corrompu ?) : sessions ignorées"
            );
            Ok(Store::default())
        }
    }
}

fn write_store(app: &AppHandle, store: &Store) -> Result<()> {
    let dir = data_dir(app)?;
    let key = load_or_create_key(&dir)?;
    let out = encrypt(&key, &serde_json::to_vec(store)?)?;
    write_atomic(&dir.join("sessions.bin"), &out).context("écriture de sessions.bin")
}

fn update_store(app: &AppHandle, f: impl FnOnce(&mut Store)) -> Result<Store> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut store = read_store(app)?;
    f(&mut store);
    write_store(app, &store)?;
    Ok(store)
}

pub fn load_session(app: &AppHandle, provider: Provider) -> Result<Option<Session>> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = read_store(app)?;
    Ok(store.get(provider).cloned())
}

fn current_status(app: &AppHandle) -> AccountStatus {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    match read_store(app) {
        Ok(s) => s.status(),
        Err(e) => {
            eprintln!("[auth] lecture des sessions impossible : {e}");
            Store::default().status()
        }
    }
}

// ── Commandes ───────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn account_status(app: AppHandle) -> Result<AccountStatus, String> {
    Ok(current_status(&app))
}

#[tauri::command]
pub async fn account_login(app: AppHandle, provider: Provider) -> Result<AccountStatus, String> {
    let (title, login_url) = match provider {
        Provider::X => ("Connexion X", "https://x.com/i/flow/login"),
        Provider::Reddit => ("Connexion Reddit", "https://www.reddit.com/login/"),
    };
    let label = provider.login_label();

    if let Some(w) = app.get_webview_window(label) {
        let _ = w.show();
        let _ = w.set_focus();
    } else {
        let url: tauri::Url = login_url
            .parse()
            .map_err(|e| format!("URL invalide : {e}"))?;
        WebviewWindowBuilder::new(&app, label, WebviewUrl::External(url))
            .title(title)
            .inner_size(520.0, 760.0)
            .build()
            .map_err(|e| format!("Impossible d'ouvrir la fenêtre de connexion : {e}"))?;
    }

    // Les cookies sont lus depuis une tâche séparée : sur Windows,
    // `cookies_for_url` se bloque s'il est appelé depuis un handler synchrone.
    let app2 = app.clone();
    let handle = tauri::async_runtime::spawn(async move { poll_login(app2, provider).await });
    match handle.await {
        Ok(r) => r,
        Err(e) => Err(format!("Erreur interne : {e}")),
    }
}

#[tauri::command]
pub async fn account_logout(app: AppHandle, provider: Provider) -> Result<AccountStatus, String> {
    let store = update_store(&app, |s| s.set(provider, None)).map_err(|e| format!("{e:#}"))?;

    // Best effort : vider les cookies du webview pour qu'une reconnexion
    // ne soit pas instantanée avec l'ancienne session.
    if let Some(w) = app.get_webview_window(provider.login_label()) {
        let _ = w.close();
    }
    clear_webview_data(&app).await;

    let status = store.status();
    let _ = app.emit("account-changed", &status);
    Ok(status)
}

/// Vide les données de navigation du profil webview via une fenêtre invisible.
/// Si l'API échoue, on ignore (la session locale est déjà supprimée).
async fn clear_webview_data(app: &AppHandle) {
    const LABEL: &str = "clear-data";
    let window = match app.get_webview_window(LABEL) {
        Some(w) => w,
        None => {
            let url: tauri::Url = match "about:blank".parse() {
                Ok(u) => u,
                Err(_) => return,
            };
            match WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(url))
                .visible(false)
                .build()
            {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("[auth] nettoyage du webview ignoré : {e}");
                    return;
                }
            }
        }
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    let w2 = window.clone();
    let res = tauri::async_runtime::spawn_blocking(move || w2.clear_all_browsing_data()).await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => eprintln!("[auth] clear_all_browsing_data a échoué : {e}"),
        Err(e) => eprintln!("[auth] clear_all_browsing_data interrompu : {e}"),
    }
    let _ = window.close();
}

// ── Boucle de connexion ─────────────────────────────────────────────────────

async fn poll_login(app: AppHandle, provider: Provider) -> Result<AccountStatus, String> {
    let label = provider.login_label();
    let (cookie_url, session_ok): (&str, fn(&[SessionCookie]) -> bool) = match provider {
        Provider::X => ("https://x.com/", |c| has(c, "auth_token") && has(c, "ct0")),
        Provider::Reddit => ("https://www.reddit.com/", |c| has(c, "reddit_session")),
    };
    let url: tauri::Url = cookie_url
        .parse()
        .map_err(|e| format!("URL invalide : {e}"))?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;

    loop {
        tokio::time::sleep(POLL_INTERVAL).await;

        let Some(window) = app.get_webview_window(label) else {
            return Err("Connexion annulée".into());
        };
        if Instant::now() >= deadline {
            let _ = window.close();
            return Err("Délai de connexion dépassé".into());
        }

        let cookies: Vec<SessionCookie> = match window.cookies_for_url(url.clone()) {
            Ok(list) => list
                .iter()
                .map(|c| SessionCookie {
                    name: c.name().to_string(),
                    value: c.value().to_string(),
                    domain: c.domain().unwrap_or("").to_string(),
                })
                .collect(),
            Err(_) => continue,
        };
        if !session_ok(&cookies) {
            continue;
        }

        let mut session = Session {
            cookies,
            username: None,
            user_id: None,
            saved_at: now_ms() / 1000,
        };
        if provider == Provider::X {
            session.user_id = session.get("twid").and_then(x::user_id_from_twid);
        }
        session.username = fetch_username(provider, &session).await;

        let store = update_store(&app, |s| s.set(provider, Some(session)))
            .map_err(|e| format!("Sauvegarde de la session impossible : {e:#}"))?;
        let _ = window.close();
        let status = store.status();
        let _ = app.emit("account-changed", &status);
        return Ok(status);
    }
}

fn has(cookies: &[SessionCookie], name: &str) -> bool {
    cookies
        .iter()
        .any(|c| c.name == name && !c.value.is_empty())
}

async fn fetch_username(provider: Provider, session: &Session) -> Option<String> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(15))
        .build()
        .ok()?;
    let cookie = session.cookie_header();
    match provider {
        Provider::X => {
            let ct0 = session.get("ct0")?;
            let resp = client
                .get("https://api.x.com/1.1/account/settings.json")
                .header("authorization", x::BEARER)
                .header("x-csrf-token", ct0)
                .header("x-twitter-auth-type", "OAuth2Session")
                .header("cookie", cookie)
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let v: serde_json::Value = resp.json().await.ok()?;
            v.get("screen_name")?.as_str().map(str::to_string)
        }
        Provider::Reddit => {
            let resp = client
                .get(reddit::ME_URL)
                .header("cookie", cookie)
                .header("accept", "application/json")
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let v: serde_json::Value = resp.json().await.ok()?;
            reddit::me_name(&v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Vecteur AES-256-GCM connu (McGrew & Viega, cas 14) : garantit que les sessions.bin existants restent lisibles.
    #[test]
    fn decrypts_known_vector() {
        let blob = hex(concat!(
            "000000000000000000000000",         // nonce
            "cea7403d4d606b6e074ec5d3baf39d18", // texte chiffré
            "d0d1c8a799996bf0265b98b5d48ab919", // tag
        ));
        assert_eq!(decrypt(&[0; 32], &blob), Some(vec![0; 16]));
        assert_eq!(decrypt(&[1; 32], &blob), None);
        assert_eq!(decrypt(&[0; 32], &blob[..5]), None);
    }

    #[test]
    fn encrypt_roundtrip_uses_fresh_nonce() {
        let key = [7; 32];
        let (a, b) = (encrypt(&key, b"x").unwrap(), encrypt(&key, b"x").unwrap());
        assert_eq!(a.len(), 12 + 1 + 16);
        assert_ne!(a[..12], b[..12]);
        assert_eq!(decrypt(&key, &a).as_deref(), Some(&b"x"[..]));
    }
}
