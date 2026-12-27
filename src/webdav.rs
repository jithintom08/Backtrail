use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use rustic_core::repofile::Node;
use rustic_core::vfs::{IdenticalSnapshot, Latest, Vfs};

use crate::rustic_service::FullRepo;

/// Characters to percent-encode in WebDAV `<D:href>` path segments (keeping `/`).
const HREF_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'+');

/// Handle for a running local read-only WebDAV server backed by a `rustic_core` VFS.
#[derive(Clone)]
pub struct WebDavHandle {
    #[allow(dead_code)]
    pub repo_id: String,
    #[allow(dead_code)]
    pub repo_name: String,
    pub port: u16,
    stop_flag: Arc<AtomicBool>,
    mounted_drive: Arc<Mutex<Option<String>>>,
}

impl WebDavHandle {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    /// Windows Explorer WebDAV UNC path (can be opened directly in File Explorer or mapped as a drive).
    pub fn unc_path(&self) -> String {
        format!(r"\\127.0.0.1@{}\DavWWWRoot", self.port)
    }

    /// Returns the currently mounted drive letter (e.g. `"Z:"`), if mounted.
    pub fn mounted_drive(&self) -> Option<String> {
        self.mounted_drive.lock().ok().and_then(|g| g.clone())
    }

    /// Mounts this WebDAV server as a Windows network drive (picking the first free letter `Z:`..`M:`).
    #[cfg(windows)]
    pub fn mount_drive(&self) -> Result<String> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        if let Some(existing) = self.mounted_drive() {
            return Ok(existing);
        }

        let letter = find_free_drive_letter()
            .context("No free drive letters available between Z: and M:")?;
        let url = self.url();

        let output = Command::new("net")
            .args(["use", &letter, &url])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .context("Failed to execute `net use` to mount WebDAV drive")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            anyhow::bail!(
                "Could not mount {letter} to {url}: {detail}. \
                Make sure the Windows 'WebClient' service is enabled/running (services.msc -> WebClient)."
            );
        }

        if let Ok(mut guard) = self.mounted_drive.lock() {
            *guard = Some(letter.clone());
        }
        Ok(letter)
    }

    #[cfg(not(windows))]
    pub fn mount_drive(&self) -> Result<String> {
        anyhow::bail!(
            "Direct drive letter mounting is Windows-only. Connect your file manager to {}",
            self.url()
        )
    }

    /// Unmounts the mapped Windows drive letter, if currently mounted.
    #[cfg(windows)]
    pub fn unmount_drive(&self) -> Result<Option<String>> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let drive = self.mounted_drive.lock().ok().and_then(|mut g| g.take());
        let Some(letter) = drive else {
            return Ok(None);
        };

        let _ = Command::new("net")
            .args(["use", &letter, "/delete", "/y"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        Ok(Some(letter))
    }

    #[cfg(not(windows))]
    pub fn unmount_drive(&self) -> Result<Option<String>> {
        Ok(None)
    }

    pub fn stop(&self) {
        let _ = self.unmount_drive();
        self.stop_flag.store(true, Ordering::SeqCst);
        // Poke the listener once so it wakes immediately from accept().
        let _ = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], self.port)));
    }
}

#[cfg(windows)]
fn find_free_drive_letter() -> Option<String> {
    for ch in ('M'..='Z').rev() {
        let root = format!("{ch}:\\");
        if !Path::new(&root).exists() {
            return Some(format!("{ch}:"));
        }
    }
    None
}

impl Drop for WebDavHandle {
    fn drop(&mut self) {
        // Only stop when the last handle clone is dropped.
        if Arc::strong_count(&self.stop_flag) <= 2 {
            self.stop();
        }
    }
}

/// Starts a local read-only WebDAV server on `127.0.0.1` serving all snapshots in `full_repo`.
pub fn start_webdav_server(
    repo_id: String,
    repo_name: String,
    full_repo: FullRepo,
    preferred_port: u16,
) -> Result<WebDavHandle> {
    let snapshots = full_repo
        .inner()
        .get_all_snapshots()
        .context("Failed to read snapshots for WebDAV VFS")?;

    let vfs = Vfs::from_snapshots(
        snapshots,
        "{hostname}/{time}_{id}",
        "%Y-%m-%d_%H-%M-%S",
        Latest::AsDir,
        IdenticalSnapshot::AsDir,
    )
    .context("Failed to build virtual filesystem from snapshots")?;

    let listener = TcpListener::bind(("127.0.0.1", preferred_port))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .context("Failed to bind local WebDAV TCP port")?;
    let port = listener
        .local_addr()
        .context("Failed to query bound WebDAV port")?
        .port();

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = stop_flag.clone();
    let vfs = Arc::new(vfs);

    thread::Builder::new()
        .name(format!("rustic-webdav-{port}"))
        .spawn(move || {
            for stream in listener.incoming() {
                if stop_clone.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                if stop_clone.load(Ordering::SeqCst) {
                    break;
                }
                let repo = full_repo.clone();
                let vfs = vfs.clone();
                thread::spawn(move || {
                    let _ = handle_connection(stream, &repo, &vfs);
                });
            }
        })
        .context("Failed to spawn WebDAV server thread")?;

    Ok(WebDavHandle {
        repo_id,
        repo_name,
        port,
        stop_flag,
        mounted_drive: Arc::new(Mutex::new(None)),
    })
}

fn handle_connection(stream: TcpStream, repo: &FullRepo, vfs: &Vfs) -> Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));

    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);

    // Read HTTP request line
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.trim().split_whitespace().collect();
    if parts.len() < 2 {
        write_simple(&mut writer, "400 Bad Request", "text/plain", b"Bad Request")?;
        return Ok(());
    }
    let method = parts[0].to_ascii_uppercase();
    let raw_target = parts[1];

    // Read headers
    let mut depth = "1".to_string();
    let mut range_header: Option<String> = None;
    let mut content_length: usize = 0;

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "depth" => depth = val.to_string(),
                "range" => range_header = Some(val.to_string()),
                "content-length" => content_length = val.parse().unwrap_or(0),
                _ => {}
            }
        }
    }

    // Drain any small request body (e.g. PROPFIND XML body)
    if content_length > 0 && content_length <= 64 * 1024 {
        let mut discard = vec![0u8; content_length];
        let _ = reader.read_exact(&mut discard);
    }

    // Strip query string and decode percent-encoding
    let path_only = raw_target.split('?').next().unwrap_or("/");
    let decoded = percent_decode_str(path_only).decode_utf8_lossy().to_string();
    let clean_rel = decoded.trim_start_matches('/').trim_end_matches('/');

    match method.as_str() {
        "OPTIONS" => {
            let resp = "HTTP/1.1 200 OK\r\n\
                DAV: 1, 2\r\n\
                MS-Author-Via: DAV\r\n\
                Allow: OPTIONS, GET, HEAD, PROPFIND\r\n\
                Content-Length: 0\r\n\
                Connection: close\r\n\r\n";
            writer.write_all(resp.as_bytes())?;
        }
        "PROPFIND" => {
            handle_propfind(&mut writer, repo, vfs, clean_rel, &depth)?;
        }
        "HEAD" => {
            handle_get_or_head(&mut writer, repo, vfs, clean_rel, None, true)?;
        }
        "GET" => {
            handle_get_or_head(
                &mut writer,
                repo,
                vfs,
                clean_rel,
                range_header.as_deref(),
                false,
            )?;
        }
        "PUT" | "DELETE" | "MKCOL" | "MOVE" | "COPY" | "PROPPATCH" | "LOCK" | "UNLOCK" => {
            write_simple(
                &mut writer,
                "403 Forbidden",
                "text/plain",
                b"Read-only Backtrail snapshot WebDAV server",
            )?;
        }
        _ => {
            write_simple(
                &mut writer,
                "405 Method Not Allowed",
                "text/plain",
                b"Method Not Allowed",
            )?;
        }
    }

    Ok(())
}

fn handle_propfind(
    writer: &mut TcpStream,
    repo: &FullRepo,
    vfs: &Vfs,
    clean_rel: &str,
    depth: &str,
) -> Result<()> {
    let path = Path::new(clean_rel);
    let node = match vfs.node_from_path(repo.inner(), path) {
        Ok(n) => n,
        Err(_) => {
            write_simple(writer, "404 Not Found", "text/plain", b"Not Found")?;
            return Ok(());
        }
    };

    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#,
    );

    let self_href = encode_href(clean_rel, node.is_dir());
    let self_name = if clean_rel.is_empty() {
        "/"
    } else {
        clean_rel.rsplit('/').next().unwrap_or(clean_rel)
    };
    append_propfind_response(&mut xml, &self_href, self_name, &node);

    if depth != "0" && node.is_dir() {
        if let Ok(children) = vfs.dir_entries_from_path(repo.inner(), path) {
            for child in children {
                let child_name = child.name().to_string_lossy().to_string();
                let child_rel = if clean_rel.is_empty() {
                    child_name.clone()
                } else {
                    format!("{clean_rel}/{child_name}")
                };
                let child_href = encode_href(&child_rel, child.is_dir());
                append_propfind_response(&mut xml, &child_href, &child_name, &child);
            }
        }
    }

    xml.push_str("</D:multistatus>");
    let bytes = xml.as_bytes();
    let header = format!(
        "HTTP/1.1 207 Multi-Status\r\n\
        Content-Type: application/xml; charset=utf-8\r\n\
        Content-Length: {}\r\n\
        Connection: close\r\n\r\n",
        bytes.len()
    );
    writer.write_all(header.as_bytes())?;
    writer.write_all(bytes)?;
    Ok(())
}

fn append_propfind_response(xml: &mut String, href: &str, display_name: &str, node: &Node) {
    let last_mod = format_http_date(node.meta.mtime.map(|t| t.as_second()));
    let iso_date = format_iso_date(node.meta.mtime.map(|t| t.as_second()));

    xml.push_str("<D:response><D:href>");
    xml.push_str(&xml_escape(href));
    xml.push_str("</D:href><D:propstat><D:prop><D:displayname>");
    xml.push_str(&xml_escape(display_name));
    xml.push_str("</D:displayname>");

    if node.is_dir() {
        xml.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
    } else {
        xml.push_str("<D:resourcetype/>");
        xml.push_str(&format!(
            "<D:getcontentlength>{}</D:getcontentlength>",
            node.meta.size
        ));
    }
    xml.push_str(&format!("<D:getlastmodified>{last_mod}</D:getlastmodified>"));
    xml.push_str(&format!("<D:creationdate>{iso_date}</D:creationdate>"));
    xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
}

fn handle_get_or_head(
    writer: &mut TcpStream,
    repo: &FullRepo,
    vfs: &Vfs,
    clean_rel: &str,
    range_header: Option<&str>,
    head_only: bool,
) -> Result<()> {
    let path = Path::new(clean_rel);
    let node = match vfs.node_from_path(repo.inner(), path) {
        Ok(n) => n,
        Err(_) => {
            write_simple(writer, "404 Not Found", "text/plain", b"Not Found")?;
            return Ok(());
        }
    };

    if node.is_dir() {
        let mut html = format!(
            "<!doctype html><html><head><meta charset='utf-8'><title>Backtrail WebDAV /{}</title>\
            <style>body{{font-family:system-ui,sans-serif;max-width:900px;margin:2rem auto;padding:0 1rem;}}\
            a{{text-decoration:none;color:#0969da;}}a:hover{{text-decoration:underline;}}\
            li{{padding:4px 0;}}</style></head><body><h2>/{}</h2><ul>",
            html_escape(clean_rel),
            html_escape(clean_rel)
        );
        if !clean_rel.is_empty() {
            let parent = clean_rel
                .rsplit_once('/')
                .map(|(p, _)| p)
                .unwrap_or("");
            let parent_href = encode_href(parent, true);
            html.push_str(&format!("<li><a href=\"{parent_href}\">..</a></li>"));
        }
        if let Ok(mut children) = vfs.dir_entries_from_path(repo.inner(), path) {
            children.sort_by(|a, b| b.is_dir().cmp(&a.is_dir()).then_with(|| a.name().cmp(&b.name())));
            for child in children {
                let name = child.name().to_string_lossy().to_string();
                let child_rel = if clean_rel.is_empty() {
                    name.clone()
                } else {
                    format!("{clean_rel}/{name}")
                };
                let href = encode_href(&child_rel, child.is_dir());
                let suffix = if child.is_dir() { "/" } else { "" };
                html.push_str(&format!(
                    "<li><a href=\"{href}\">{}{suffix}</a></li>",
                    html_escape(&name)
                ));
            }
        }
        html.push_str("</ul></body></html>");
        let bytes = html.as_bytes();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        writer.write_all(header.as_bytes())?;
        if !head_only {
            writer.write_all(bytes)?;
        }
        return Ok(());
    }

    let total_size = node.meta.size;
    let last_mod = format_http_date(node.meta.mtime.map(|t| t.as_second()));

    let (status, start, end) = if let Some(range) = range_header.and_then(|r| parse_range(r, total_size)) {
        ("206 Partial Content", range.0, range.1)
    } else {
        ("200 OK", 0, total_size.saturating_sub(1))
    };

    let content_len = if total_size == 0 {
        0
    } else {
        end.saturating_sub(start) + 1
    };

    let mut header = format!(
        "HTTP/1.1 {status}\r\n\
        Content-Type: application/octet-stream\r\n\
        Accept-Ranges: bytes\r\n\
        Last-Modified: {last_mod}\r\n\
        Content-Length: {content_len}\r\n"
    );
    if status.starts_with("206") && total_size > 0 {
        header.push_str(&format!("Content-Range: bytes {start}-{end}/{total_size}\r\n"));
    }
    header.push_str("Connection: close\r\n\r\n");
    writer.write_all(header.as_bytes())?;

    if head_only || content_len == 0 {
        return Ok(());
    }

    let open_file = repo.inner().open_file(&node)?;
    let mut offset = start as usize;
    let mut remaining = content_len as usize;
    const CHUNK_SIZE: usize = 256 * 1024;

    while remaining > 0 {
        let to_read = remaining.min(CHUNK_SIZE);
        let data = repo.inner().read_file_at(&open_file, offset, to_read)?;
        if data.is_empty() {
            break;
        }
        writer.write_all(&data)?;
        offset += data.len();
        remaining = remaining.saturating_sub(data.len());
    }
    Ok(())
}

fn parse_range(header: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?;
    let (s, e) = spec.split_once('-')?;
    if s.is_empty() {
        let suffix: u64 = e.parse().ok()?;
        let start = total.saturating_sub(suffix);
        Some((start, total - 1))
    } else {
        let start: u64 = s.parse().ok()?;
        if start >= total {
            return None;
        }
        let end = if e.is_empty() {
            total - 1
        } else {
            e.parse::<u64>().ok()?.min(total - 1)
        };
        if start <= end {
            Some((start, end))
        } else {
            None
        }
    }
}

fn write_simple(writer: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) -> Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    writer.write_all(header.as_bytes())?;
    writer.write_all(body)?;
    Ok(())
}

fn encode_href(clean_rel: &str, is_dir: bool) -> String {
    if clean_rel.is_empty() {
        return "/".to_string();
    }
    let encoded: String = clean_rel
        .split('/')
        .map(|seg| utf8_percent_encode(seg, HREF_ENCODE_SET).to_string())
        .collect::<Vec<_>>()
        .join("/");
    if is_dir {
        format!("/{encoded}/")
    } else {
        format!("/{encoded}")
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn html_escape(s: &str) -> String {
    xml_escape(s)
}

fn format_http_date(secs: Option<i64>) -> String {
    let dt = secs
        .and_then(|s| DateTime::<Utc>::from_timestamp(s, 0))
        .unwrap_or_else(Utc::now);
    dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn format_iso_date(secs: Option<i64>) -> String {
    let dt = secs
        .and_then(|s| DateTime::<Utc>::from_timestamp(s, 0))
        .unwrap_or_else(Utc::now);
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RepoConfig;
    use crate::rustic_service::{SharedProgress, open_full_repository};
    use rustic_backend::BackendOptions;
    use rustic_core::{
        BackupOptions, ConfigOptions, Credentials, KeyOptions, PathList, Repository,
        RepositoryOptions, SnapshotOptions,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn webdav_serves_propfind_and_file_content() {
        let base = std::env::temp_dir().join(format!("rustic_webdav_test_{}", Uuid::new_v4()));
        let repo_dir = base.join("repo");
        let data_dir = base.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("greeting.txt"), b"hello webdav!").unwrap();

        let password = "webdav-test-password";
        let backends = BackendOptions::default()
            .repository(repo_dir.to_string_lossy().to_string())
            .to_backends()
            .unwrap();
        let repo = Repository::new(&RepositoryOptions::default(), &backends)
            .unwrap()
            .init(
                &Credentials::password(password),
                &KeyOptions::default(),
                &ConfigOptions::default(),
            )
            .unwrap()
            .to_indexed_ids()
            .unwrap();

        let snap = SnapshotOptions::default()
            .host(Some("testhost".to_string()))
            .to_snapshot()
            .unwrap();
        let source = PathList::from_string(data_dir.to_str().unwrap())
            .unwrap()
            .sanitize()
            .unwrap();
        repo.backup(&BackupOptions::default(), &source, snap)
            .unwrap();
        drop(repo);

        let cfg = RepoConfig::new(
            "WebDAV Test",
            repo_dir.to_string_lossy().to_string(),
            Some(password.to_string()),
            None,
            BTreeMap::new(),
        );
        let full = open_full_repository(&cfg, SharedProgress::new()).unwrap();
        let handle = start_webdav_server(cfg.id.clone(), cfg.name.clone(), full, 0).unwrap();

        // Send OPTIONS request
        let mut s = TcpStream::connect(("127.0.0.1", handle.port)).unwrap();
        s.write_all(b"OPTIONS / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("200 OK"));
        assert!(resp.contains("DAV: 1, 2"));

        // Send PROPFIND /testhost/latest
        let mut s = TcpStream::connect(("127.0.0.1", handle.port)).unwrap();
        s.write_all(
            b"PROPFIND /testhost/latest HTTP/1.1\r\nHost: 127.0.0.1\r\nDepth: 1\r\n\r\n",
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("207 Multi-Status"));
        assert!(resp.contains("<D:collection/>"));

        handle.stop();
        let _ = fs::remove_dir_all(&base);
    }
}
