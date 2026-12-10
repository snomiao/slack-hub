//! `slack files ls` (`list`), `slack download <ref> [dest]` and `slack upload
//! <target> <file..>`: ts/cli.ts cmdFilesList, cmdDownload and the upload
//! handler with cmdUpload, and ts/slack.ts filesList and uploadFile, as
//! main.rs' NATIVE table dispatches them (yargs.rs has parsed the command
//! line, the middleware has run). tests/parity/channel-files.test.ts holds
//! the proof.
//!
//! A download is a read: whatever only the JavaScript can report (a status
//! line this binary cannot vouch for, a body bun would decode, a file it
//! cannot write) is handed back, and the JavaScript fetches again. An upload
//! is a write from the first POST of the file's bytes on: up to there the
//! same holds, and after it every failure is reported here, in the
//! TypeScript's words. Paths are joined and named as `node:path` does it
//! where the binary runs: POSIX paths on Linux and macOS, `path.win32` on
//! Windows (rs/src/nodepath.rs).

use crate::api::{self, Api, Fail};
use crate::delete::{code_of, confirms, self_identity, thrown, truthy_str};
use crate::middleware::Ready;
use crate::send::{self, Code, Stop};
use crate::writers::fmt_size;
use crate::yargs::Argv;
use crate::{cli, gate, js, jsre, nodepath, out, quiet, resolve, urlguard};
use serde_json::{json, Map, Value};
use std::path::Path;

// ─────────────────────────────── files ls ───────────────────────────────

struct LsOpts {
    limit: f64,
    types: Option<String>,
    channel: Option<String>,
    user: Option<String>,
    jsonl: bool,
}

/// The `files ls` handler's argv: `limit: argv.limit`, `--type`,
/// `--channel` and `--user` when truthy, `argv.json ? "jsonl" : argv.format`.
/// `None` hands back a value given twice (an array the TypeScript would
/// carry on with).
fn ls_opts(argv: &Argv) -> Option<LsOpts> {
    let s = |k: &str| truthy_str(argv, k).ok();
    Some(LsOpts {
        limit: cli::number(argv, "limit")?,
        types: s("type")?,
        channel: s("channel")?,
        user: s("user")?,
        jsonl: js::truthy(argv.get("json")) || argv.get("format") == Some(&json!("jsonl")),
    })
}

/// The `files ls` handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let Some(o) = ls_opts(argv) else { out::hand_back() };
    cli::serve(ready, |api, token, cookie| answer_ls(api, token, cookie, &o))
}

/// `files.slice(0, end)`: the end as ToIntegerOrInfinity, from the back when
/// negative.
fn slice_end(len: usize, end: f64) -> usize {
    let e = end.trunc();
    if e < 0.0 {
        (len as f64 + e).max(0.0) as usize
    } else {
        e.min(len as f64) as usize
    }
}

/// `s.padEnd(n)`, in UTF-16 code units.
fn pad_end(s: &str, n: usize) -> String {
    format!("{s}{}", " ".repeat(n.saturating_sub(js::utf16_len(s))))
}

/// `s.padStart(n)`, in UTF-16 code units.
fn pad_start(s: &str, n: usize) -> String {
    format!("{}{s}", " ".repeat(n.saturating_sub(js::utf16_len(s))))
}

/// `asRecord(v)`: a plain object, else `{}`.
fn as_record(v: &Value) -> Value {
    if v.is_object() {
        v.clone()
    } else {
        Value::Object(Map::new())
    }
}

/// cmdFilesList: files.list page by page (200 a page) until `limit` rows or
/// the last page, then a line each.
fn answer_ls(api: &Api, token: &str, cookie: Option<&str>, o: &LsOpts) -> Result<Vec<String>, Fail> {
    let channel_id = match &o.channel {
        Some(c) => Some(resolve::resolve_channel(api, token, c, cookie)?),
        None => None,
    };
    let mut files: Vec<Value> = Vec::new();
    let mut page = 1.0_f64;
    loop {
        // ts/slack.ts filesList: count and page clamped, then the filters.
        let page_s = js::num_to_string(page.max(1.0));
        let mut params = vec![("count", "200"), ("page", page_s.as_str())];
        if let Some(t) = &o.types {
            params.push(("types", t));
        }
        if let Some(c) = &channel_id {
            params.push(("channel", c));
        }
        if let Some(u) = &o.user {
            params.push(("user", u));
        }
        let resp = api.get(token, "files.list", &params, cookie)?;
        files.extend(js::array(js::get(Some(&resp), "files")).iter().map(as_record));
        let pages = js::to_number(Some(js::coalesce(js::get(js::get(Some(&resp), "paging"), "pages"), None).unwrap_or(&json!(1))));
        page += 1.0;
        if !((files.len() as f64) < o.limit && page <= pages) {
            break;
        }
    }
    files.truncate(slice_end(files.len(), o.limit));
    let field = |f: &Value, k: &str| js::coalesce(js::get(Some(f), k), None).cloned();
    Ok(files
        .iter()
        .map(|f| {
            if o.jsonl {
                let mut m = Map::new();
                m.insert("id".into(), field(f, "id").unwrap_or(Value::Null));
                m.insert("name".into(), field(f, "name").or_else(|| field(f, "title")).unwrap_or(Value::Null));
                for k in ["filetype", "size", "user", "created", "permalink"] {
                    m.insert(k.into(), field(f, k).unwrap_or(Value::Null));
                }
                return js::stringify(&Value::Object(m));
            }
            let id = js::to_string(Some(&field(f, "id").unwrap_or_else(|| json!(""))));
            let name = gate::string(Some(f), "name").or_else(|| gate::string(Some(f), "title")).map_or_else(|| id.clone(), str::to_string);
            let ft = gate::string(Some(f), "filetype").unwrap_or("?");
            let size = match js::get(Some(f), "size") {
                Some(Value::Number(n)) => fmt_size(n.as_f64().unwrap_or(f64::NAN)),
                _ => String::new(),
            };
            format!("{id}  {}  {}  {name}", pad_end(ft, 7), pad_start(&size, 9))
        })
        .collect())
}

// ─────────────────────────────── node:path ───────────────────────────────

/// `path.basename(p)`: the last segment, trailing slashes dropped (on
/// Windows `path.win32.basename`, either separator, never a drive's `X:`).
fn basename(p: &str) -> String {
    basename_as(p, nodepath::WIN)
}

fn basename_as(p: &str, win: bool) -> String {
    if win {
        return nodepath::basename(p);
    }
    let t = p.trim_end_matches('/');
    t.rsplit('/').next().unwrap_or("").to_string()
}

/// `path.normalize(p)` (POSIX): `.` and empty segments dropped, `..` taking
/// the one before it (kept at the start of a relative path), a trailing
/// slash kept.
fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let absolute = p.starts_with('/');
    let trailing = p.ends_with('/');
    let mut segs: Vec<&str> = Vec::new();
    for s in p.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                if segs.last().is_some_and(|l| *l != "..") {
                    segs.pop();
                } else if !absolute {
                    segs.push("..");
                }
            }
            s => segs.push(s),
        }
    }
    let body = segs.join("/");
    if body.is_empty() {
        return if absolute { "/".into() } else if trailing { "./".into() } else { ".".into() };
    }
    let body = if trailing { format!("{body}/") } else { body };
    if absolute {
        format!("/{body}")
    } else {
        body
    }
}

/// `path.join(a, b)`: the non-empty parts joined, normalised (on Windows
/// `path.win32.join`).
fn join(a: &str, b: &str) -> String {
    join_as(a, b, nodepath::WIN)
}

fn join_as(a: &str, b: &str, win: bool) -> String {
    if win {
        return nodepath::join(&[a, b]);
    }
    let parts: Vec<&str> = [a, b].into_iter().filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return ".".into();
    }
    normalize(&parts.join("/"))
}

// ─────────────────────────────── download ───────────────────────────────

/// ts/cli.ts parseFileId: an F-id (any case), or the file id of a
/// `/files/<UID>/<FID>` permalink.
fn parse_file_id(r: &str) -> Option<String> {
    let b = r.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'F' | b'f') && b[1..].iter().all(u8::is_ascii_alphanumeric) {
        return Some(r.to_string());
    }
    let re = jsre::Re::new(r"\/files\/[A-Za-z0-9]+\/(F[A-Za-z0-9]+)", "").ok()?;
    let u = jsre::utf16(r);
    re.exec(&u, 0)?.text(&u, 1)
}

/// The `download` handler.
pub fn download(ready: &Ready, argv: &Argv) -> ! {
    let (Some(r), Some(dest)) = (argv.str("ref").map(str::to_string), cli::opt_str(argv, "dest")) else { out::hand_back() };
    let Some(token) = ready.token.as_deref() else { out::hand_back() };
    ready.tok();
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    match cmd_download(&api, token, ready.cookie.as_deref(), &r, dest.as_deref()) {
        Ok(()) => out::exit(0),
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => cli::fail(&e.message()),
    }
}

/// cmdDownload: files.info, the file's bytes with the token (and the cookie,
/// whatever the token), written to `dest`, into `dest` when it is a
/// directory, or to the file's own name in the working directory.
fn cmd_download(api: &Api, token: &str, cookie: Option<&str>, r: &str, dest: Option<&str>) -> Result<(), Fail> {
    let Some(file_id) = parse_file_id(r) else {
        return Err(Fail::Error(format!("Not a file ID or file permalink: {r}\nExpected F… or https://<ws>.slack.com/files/<UID>/<FID>/<name>")));
    };
    let info = api.get(token, "files.info", &[("file", &file_id)], cookie)?;
    let f = js::get(Some(&info), "file");
    let name = gate::string(f, "name").or_else(|| gate::string(f, "title")).unwrap_or(&file_id).to_string();
    let url = gate::string(f, "url_private_download").or_else(|| gate::string(f, "url_private")).unwrap_or("");
    if url.is_empty() {
        return Err(Fail::Error(format!("files.info returned no download URL for {file_id}")));
    }
    let authorization = format!("Bearer {token}");
    let cookie_header = cookie.filter(|c| !c.is_empty()).map(|c| format!("d={c}"));
    let mut headers = vec![("Authorization", authorization.as_str())];
    if let Some(c) = &cookie_header {
        headers.push(("Cookie", c));
    }
    let res = api.raw_get("the download", url, &headers)?;
    if !res.ok() {
        let Some(reason) = res.reason else { return Err(Fail::HandBack) };
        return Err(Fail::Error(format!("Download failed: HTTP {} {reason}", res.status)));
    }
    if res.encoded {
        return Err(Fail::HandBack);
    }
    let out_path = match dest {
        None => name.clone(),
        Some(d) if !d.is_empty() && Path::new(d).is_dir() => join(d, &basename(&name)),
        Some(d) => d.to_string(),
    };
    // writeFileSync's failures are in bun's words: the JavaScript's to report.
    std::fs::write(&out_path, &res.body).map_err(|_| Fail::HandBack)?;
    out::out(&format!("✓ Downloaded {name} ({}) → {out_path}", fmt_size(res.body.len() as f64)));
    Ok(())
}

// ─────────────────────────────── upload ───────────────────────────────

/// UploadArgs, as the upload handler fills it from argv.
struct UploadArgs {
    target: String,
    file_paths: Vec<String>,
    title: Option<String>,
    comment: Option<String>,
    code: Option<Code>,
    channel_id: Option<String>,
    user_id: Option<String>,
    allow_url_adjacent: bool,
}

/// `argv.file`: every path a string.
fn strings(v: Option<&Value>) -> Option<Vec<String>> {
    js_strings(v?.as_array()?)
}

fn js_strings(a: &[Value]) -> Option<Vec<String>> {
    a.iter().map(|v| v.as_str().map(str::to_string)).collect()
}

/// The upload handler's argv: each option only when truthy. `None` hands
/// back a value the TypeScript would carry on with as it is (an option given
/// twice).
fn upload_args(argv: &Argv) -> Option<UploadArgs> {
    Some(UploadArgs {
        target: argv.str("target")?.to_string(),
        file_paths: strings(argv.get("file"))?,
        title: truthy_str(argv, "title").ok()?,
        comment: truthy_str(argv, "comment").ok()?,
        code: code_of(argv).ok()?,
        channel_id: truthy_str(argv, "channel-id").ok()?,
        user_id: truthy_str(argv, "user-id").ok()?,
        allow_url_adjacent: js::truthy(argv.get("allow-url-adjacent")),
    })
}

/// The `upload` handler: `--as-bot` uploads with the bot token (and no
/// cookie), else the token and cookie of the workspace.
pub fn upload(ready: &Ready, argv: &Argv) -> ! {
    let Some(a) = upload_args(argv) else { out::hand_back() };
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let (token, cookie) = if js::truthy(argv.get("as-bot")) {
        match ready.bot_token.clone() {
            Some(b) => (b, None),
            None => {
                out::err("Error: --as-bot needs a bot token (SLACK_BOT_TOKEN)");
                out::exit(1)
            }
        }
    } else {
        let Some(t) = ready.token.clone() else { out::hand_back() };
        ready.tok();
        (t, ready.cookie.clone().filter(|c| !c.is_empty()))
    };
    match cmd_upload(&api, ready, &token, cookie.as_deref(), &a) {
        Ok(()) => out::exit(0),
        Err(e) => thrown(e),
    }
}

/// One file of the batch, as cmdUpload describes it.
struct Upload {
    fp: String,
    filename: String,
    title: String,
    size_fmt: String,
}

/// A path the TypeScript reads without an error of its runtime's: a regular
/// file this process can open.
fn readable_file(fp: &str) -> bool {
    std::fs::metadata(fp).is_ok_and(|m| m.is_file()) && std::fs::File::open(fp).is_ok()
}

/// cmdUpload: the URL guard on the comment, every path checked, the
/// destination, the DM-to-yourself warning, the confirm gate over the whole
/// batch, then each file uploaded in turn.
fn cmd_upload(api: &Api, ready: &Ready, token: &str, cookie: Option<&str>, a: &UploadArgs) -> Result<(), Stop> {
    if let Some(c) = &a.comment {
        let mut warn = |m: &str| out::err(m);
        urlguard::guard_url_boundaries(c, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;
    }
    for fp in &a.file_paths {
        if !Path::new(fp).exists() {
            out::err(&format!("Error: file not found: {fp}"));
            out::exit(1)
        }
    }
    // A directory or a file it cannot read fails later in bun's words.
    if !a.file_paths.iter().all(|fp| readable_file(fp)) {
        return Err(Stop::HandBack);
    }
    let target = send::target_thread(&ready.cfg, &a.target)?;
    let channel_id = match (&a.channel_id, &a.user_id) {
        (Some(c), _) => c.clone(),
        (None, Some(u)) => resolve::open_dm(api, token, u, cookie)?,
        (None, None) => resolve::resolve_channel(api, token, &target.r#ref, cookie)?,
    };
    let me = self_identity(api, token, cookie)?;
    let my_id = me.as_ref().map_or("", |m| m.user_id.as_str());
    if gate::is_self_dm_channel(api, token, &channel_id, Some(my_id), cookie) {
        out::err(&format!("Warning: \"{}\" is a DM to yourself — Slack will NOT notify you of your own upload.", a.target));
    }

    let is_batch = a.file_paths.len() > 1;
    let mut files = Vec::new();
    for fp in &a.file_paths {
        let filename = basename(fp);
        let title = if is_batch { filename.clone() } else { a.title.clone().unwrap_or_else(|| filename.clone()) };
        let size = std::fs::metadata(fp).map_err(|_| Stop::HandBack)?.len();
        files.push(Upload { fp: fp.clone(), filename, title, size_fmt: fmt_size(size as f64) });
    }

    let mut parts: Vec<&str> = vec![&channel_id];
    for f in &files {
        parts.push(&f.fp);
        parts.push(&f.title);
    }
    parts.push(my_id);
    let code = gate::safety_code(&parts);
    if !confirms(a.code.as_ref(), &code) {
        let dest_line = match target.ts.as_deref().filter(|t| !t.is_empty()) {
            Some(t) => format!("  To:    {} (thread {t})", target.r#ref),
            None => format!("  To:    {}", target.r#ref),
        };
        let from = gate::from_line(me.as_ref(), false, Some(7));
        let footer = "--------------------------------────────────".to_string();
        let lines: Vec<String> = if is_batch {
            let mut l = vec![format!("--- Uploading {} files ------------------------", files.len()), from, dest_line];
            l.extend(files.iter().map(|f| format!("    {}  ({})", f.filename, f.size_fmt)));
            l.push(footer);
            l
        } else {
            let f = &files[0];
            vec![
                "--- Uploading file ---------------------------".into(),
                from,
                dest_line,
                format!("  File:  {}", f.fp),
                format!("  Title: {}", f.title),
                format!("  Size:  {}", f.size_fmt),
                footer,
            ]
        };
        let clock = gate::clock_line(&ready.cfg, quiet::now_ms(), None)?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    let total = files.len();
    for (i, f) in files.iter().enumerate() {
        let comment = if i == 0 { a.comment.as_deref() } else { None };
        let (file_id, permalink) = upload_file(api, token, &channel_id, f, target.ts.as_deref(), comment, cookie)?;
        let prefix = if total > 1 { format!("[{}/{total}] ", i + 1) } else { String::new() };
        let url = permalink.map_or_else(String::new, |p| format!(", url: {p}"));
        out::out(&format!("{prefix}✓ Uploaded (file_id: {}{url})", js::to_string(Some(&file_id))));
    }
    Ok(())
}

/// ts/slack.ts uploadFile: an upload URL for the file's name and size, the
/// bytes POSTed to it, then files.completeUploadExternal into the channel
/// (the thread, the comment). The file id as Slack gave it, and the
/// permalink when there is one.
fn upload_file(api: &Api, token: &str, channel: &str, f: &Upload, thread_ts: Option<&str>, comment: Option<&str>, cookie: Option<&str>) -> Result<(Value, Option<String>), Stop> {
    let size = std::fs::metadata(&f.fp).map_err(|_| Stop::HandBack)?.len().to_string();
    let url_resp = api.get(token, "files.getUploadURLExternal", &[("filename", &f.filename), ("length", &size)], cookie)?;
    let upload_url = js::get(Some(&url_resp), "upload_url");
    let file_id = js::get(Some(&url_resp), "file_id").cloned();
    if !js::truthy(upload_url) || !js::truthy(file_id.as_ref()) {
        return Err(Stop::Error("files.getUploadURLExternal returned no upload_url/file_id".into()));
    }
    // A URL that is not a string goes to fetch as String(url).
    let (Some(Value::String(upload_url)), Some(file_id)) = (upload_url, file_id) else { return Err(Stop::HandBack) };
    if api::fetch_answers_itself(upload_url) {
        return Err(Stop::HandBack);
    }
    let data = std::fs::read(&f.fp).map_err(|_| Stop::HandBack)?;
    out::commit_write("the upload");
    let put = api.raw_post("the upload", upload_url, "application/octet-stream", data)?;
    if !put.ok() {
        let Some(reason) = put.reason else { return Err(Stop::HandBack) };
        return Err(Stop::Error(format!("Upload PUT failed: {} {reason}", put.status)));
    }
    let mut body = Map::new();
    body.insert("files".into(), json!([{ "id": file_id, "title": f.title }]));
    body.insert("channel_id".into(), json!(channel));
    if let Some(t) = thread_ts.filter(|t| !t.is_empty()) {
        body.insert("thread_ts".into(), json!(t));
    }
    if let Some(c) = comment.filter(|c| !c.is_empty()) {
        body.insert("initial_comment".into(), json!(c));
    }
    out::commit_write("files.completeUploadExternal");
    let resp = api.post(token, "files.completeUploadExternal", &Value::Object(body), cookie)?;
    // `completeResp.files?.[0]?.permalink`.
    let first = match js::get(Some(&resp), "files") {
        Some(Value::Array(a)) => a.first(),
        Some(Value::Object(m)) => m.get("0"),
        _ => None,
    };
    let permalink = js::get(first, "permalink");
    Ok((file_id, js::truthy(permalink).then(|| js::to_string(permalink))))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each expectation is what bun 1.4's node:path gives.
    #[test]
    fn posix_paths() {
        let basename = |p: &str| basename_as(p, false);
        let join = |a: &str, b: &str| join_as(a, b, false);
        assert_eq!(basename("a/b.txt"), "b.txt");
        assert_eq!(basename("a/b/"), "b");
        assert_eq!(basename("//"), "");
        assert_eq!(basename(""), "");
        assert_eq!(basename("x"), "x");
        assert_eq!(join("out", "a.txt"), "out/a.txt");
        assert_eq!(join("./out//", "a.txt"), "out/a.txt");
        assert_eq!(join(".", "a.txt"), "a.txt");
        assert_eq!(join("/tmp/x/..", "a"), "/tmp/a");
        assert_eq!(join("../..", "a"), "../../a");
        assert_eq!(join("a/../..", "b"), "../b");
        assert_eq!(join("/..", "a"), "/a");
        assert_eq!(join("out", ""), "out");
        assert_eq!(join("out/", ""), "out/");
        assert_eq!(join(".", ""), ".");
        assert_eq!(join("./", ""), "./");
        assert_eq!(join("/", ""), "/");
        assert_eq!(join("a/..", ""), ".");
        assert_eq!(join("a/../", ""), "./");
    }

    // bun 1.4's path.win32 (more in nodepath.rs' corpus).
    #[test]
    fn windows_paths() {
        let basename = |p: &str| basename_as(p, true);
        let join = |a: &str, b: &str| join_as(a, b, true);
        assert_eq!(basename("C:\\Users\\alice\\report.pdf"), "report.pdf");
        assert_eq!(basename("dir/sub\\a.png"), "a.png");
        assert_eq!(basename("a\\b\\"), "b");
        assert_eq!(basename("C:a.txt"), "a.txt");
        assert_eq!(basename("C:"), "");
        assert_eq!(join("out", "a.txt"), "out\\a.txt");
        assert_eq!(join("C:\\Users\\alice\\Downloads\\", "a.txt"), "C:\\Users\\alice\\Downloads\\a.txt");
        assert_eq!(join("./out//", "a.txt"), "out\\a.txt");
        assert_eq!(join("\\\\srv\\shr", "a.txt"), "\\\\srv\\shr\\a.txt");
        assert_eq!(join("D:/", "a.txt"), "D:\\a.txt");
        assert_eq!(join("..", "a.txt"), "..\\a.txt");
    }

    #[test]
    fn file_ids() {
        assert_eq!(parse_file_id("F0123ABC").as_deref(), Some("F0123ABC"));
        assert_eq!(parse_file_id("f0123abc").as_deref(), Some("f0123abc"));
        assert_eq!(parse_file_id("F"), None);
        assert_eq!(parse_file_id("https://acme.slack.com/files/U1/F2ab/x.png").as_deref(), Some("F2ab"));
        assert_eq!(parse_file_id("https://acme.slack.com/files/U1/f2/x.png"), None);
        assert_eq!(parse_file_id("/files//files/U1/F9"), Some("F9".into()));
        assert_eq!(parse_file_id("Fé"), None);
    }

    #[test]
    fn slices_and_pads() {
        assert_eq!(slice_end(5, 3.0), 3);
        assert_eq!(slice_end(5, 1.5), 1);
        assert_eq!(slice_end(5, -1.0), 4);
        assert_eq!(slice_end(5, -9.0), 0);
        assert_eq!(slice_end(5, 1e21), 5);
        assert_eq!(pad_end("png", 7), "png    ");
        assert_eq!(pad_end("markdown", 7), "markdown");
        assert_eq!(pad_start("1.0 KB", 9), "   1.0 KB");
        assert_eq!(pad_end("😀", 3), "😀 ");
    }
}
