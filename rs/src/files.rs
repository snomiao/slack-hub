//! `slack files ls` (`list`), `slack download <ref> [dest]` and `slack upload
//! <target> <file..>`: ts/cli.ts cmdFilesList, cmdDownload and the upload
//! handler with cmdUpload, and ts/slack.ts filesList and uploadFile, as
//! main.rs' NATIVE table dispatches them (yargs.rs has parsed the command
//! line, the middleware has run). tests/parity/channel-files.test.ts holds
//! the proof.
//!
//! A body fetch would decode (gzip, deflate, br, zstd) is decoded here as
//! fetch does; a file that cannot be read or written fails with the error
//! node:fs words (`ENOENT: no such file or directory, open 'x'`). An option
//! given twice is the array the TypeScript carries on with. Paths are joined and named as `node:path` does it
//! where the binary runs: POSIX paths on Linux and macOS, `path.win32` on
//! Windows (rs/src/nodepath.rs).

use crate::api::{self, Api, Fail};
use crate::delete::{code_of, confirms, self_identity, thrown};
use crate::middleware::Ready;
use crate::send::{self, Code, Stop};
use crate::writers::fmt_size;
use crate::yargs::Argv;
use crate::{cli, gate, js, jsre, nodepath, out, quiet, resolve, urlguard};
use serde_json::{json, Map, Value};
use std::path::Path;

// ─────────────────────────────── files ls ───────────────────────────────

struct LsOpts {
    /// `Number(argv.limit)`.
    limit: f64,
    types: Option<String>,
    /// `argv.channel` when truthy: a string, or the array of one given twice.
    channel: Option<Value>,
    user: Option<String>,
    jsonl: bool,
}

/// `argv[key]` when it is truthy.
fn truthy(argv: &Argv, key: &str) -> Option<Value> {
    argv.get(key).filter(|v| js::truthy(Some(v))).cloned()
}

/// The `files ls` handler's argv: `limit: argv.limit`, `--type`,
/// `--channel` and `--user` when truthy (a value given twice is its array,
/// which the query writes as `String()` does), `argv.json ? "jsonl" :
/// argv.format`.
fn ls_opts(argv: &Argv) -> LsOpts {
    let s = |k: &str| truthy(argv, k).map(|v| js::to_string(Some(&v)));
    LsOpts {
        limit: js::to_number(Some(&cli::num(argv, "limit"))),
        types: s("type"),
        channel: truthy(argv, "channel"),
        user: s("user"),
        jsonl: js::truthy(argv.get("json")) || argv.get("format") == Some(&json!("jsonl")),
    }
}

/// The `files ls` handler.
pub fn ls(ready: &Ready, argv: &Argv) -> ! {
    let o = ls_opts(argv);
    cli::serve(ready, |api, token, cookie| answer_ls(api, token, cookie, &o))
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

/// The source of parseSlackPermalink's `s.match(…)` call as bun reports it.
const PERMALINK_MATCH: &str = r"s.match(/(?:app\.slack\.com\/client\/T[A-Za-z0-9]+|[A-Za-z0-9-]+\.slack\.com\/archives)\/([A-Za-z0-9]+)(?:\/p(\d{10})(\d{6}))?/)";

/// cmdFilesList: files.list page by page (200 a page) until `limit` rows or
/// the last page, then a line each.
fn answer_ls(api: &Api, token: &str, cookie: Option<&str>, o: &LsOpts) -> Result<Vec<String>, Fail> {
    let channel_id = match &o.channel {
        Some(Value::String(c)) => Some(resolve::resolve_channel(api, token, c, cookie)?),
        // parseSlackPermalink's `s.match(…)` on the array.
        Some(_) => return Err(cli::not_a_function("s.match", PERMALINK_MATCH)),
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
    files.truncate(cli::slice_end(files.len(), o.limit));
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
    let r = argv.str("ref").unwrap_or_default().to_string();
    let dest = argv.str("dest").map(str::to_string);
    let (api, token) = cli::start(ready);
    match cmd_download(&api, token, ready.cookie.as_deref(), &r, dest.as_deref()) {
        Ok(()) => out::exit(0),
        Err(e) => cli::fail_with(e),
    }
}

/// The message of the error node:fs throws for `e` on `syscall` of `path`
/// (`ENOENT: no such file or directory, open 'x'`), as bun words it.
fn fs_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    use std::io::ErrorKind as K;
    let (code, text) = match e.kind() {
        K::NotFound => ("ENOENT", "no such file or directory"),
        K::PermissionDenied => ("EACCES", "permission denied"),
        K::IsADirectory => ("EISDIR", "illegal operation on a directory"),
        K::NotADirectory => ("ENOTDIR", "not a directory"),
        K::AlreadyExists => ("EEXIST", "file already exists"),
        K::ReadOnlyFilesystem => ("EROFS", "read-only file system"),
        K::StorageFull => ("ENOSPC", "no space left on device"),
        _ => return format!("{e}, {syscall} '{path}'"),
    };
    format!("{code}: {text}, {syscall} '{path}'")
}

/// The body as bun's fetch gives it to `arrayBuffer()`: decoded where the
/// Content-Encoding names one coding it knows (gzip, x-gzip, deflate, br,
/// zstd; any case, `identity` beside it ignored), else as it came (two
/// codings, or one it does not know). A body that does not decode fails as
/// fetch does: bun's line on stderr, then the error, which names the URL.
fn decoded(body: Vec<u8>, encoding: Option<&str>, url: &str) -> Result<Vec<u8>, Fail> {
    use std::io::Read;
    let Some(encoding) = encoding else { return Ok(body) };
    let codings: Vec<String> = encoding.split(',').map(|c| c.trim().to_ascii_lowercase()).filter(|c| c != "identity").collect();
    let [coding] = codings.as_slice() else { return Ok(body) };
    if body.is_empty() {
        return Ok(body);
    }
    let mut out = Vec::new();
    let (ok, kind) = match coding.as_str() {
        "gzip" | "x-gzip" => (flate2::read::MultiGzDecoder::new(&body[..]).read_to_end(&mut out).is_ok(), "ZlibError"),
        // zlib-wrapped, as sent; a raw deflate stream as some servers send it.
        "deflate" => {
            let ok = flate2::read::ZlibDecoder::new(&body[..]).read_to_end(&mut out).is_ok() || {
                out.clear();
                flate2::read::DeflateDecoder::new(&body[..]).read_to_end(&mut out).is_ok()
            };
            (ok, "ZlibError")
        }
        "br" => (brotli_decompressor::Decompressor::new(&body[..], 4096).read_to_end(&mut out).is_ok(), "BrotliDecompressionError"),
        "zstd" => (ruzstd::decoding::StreamingDecoder::new(&body[..]).is_ok_and(|mut d| d.read_to_end(&mut out).is_ok()), "ZstdDecompressionError"),
        _ => return Ok(body),
    };
    if !ok {
        out::err(&format!("Decompression error: {kind}"));
        return Err(Fail::Error(format!("{kind} fetching \"{url}\". For more information, pass `verbose: true` in the second argument to fetch()")));
    }
    Ok(out)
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
        let reason = res.reason.clone().unwrap_or_default();
        return Err(Fail::Error(format!("Download failed: HTTP {} {reason}", res.status)));
    }
    let body = decoded(res.body, res.encoding.as_deref(), url)?;
    let out_path = match dest {
        None => name.clone(),
        Some(d) if !d.is_empty() && Path::new(d).is_dir() => join(d, &basename(&name)),
        Some(d) => d.to_string(),
    };
    std::fs::write(&out_path, &body).map_err(|e| Fail::Error(fs_error(&e, "open", &out_path)))?;
    out::out(&format!("✓ Downloaded {name} ({}) → {out_path}", fmt_size(body.len() as f64)));
    Ok(())
}

// ─────────────────────────────── upload ───────────────────────────────

/// UploadArgs, as the upload handler fills it from argv: each option only
/// when truthy; one given twice is the array the TypeScript carries on with.
struct UploadArgs {
    target: String,
    file_paths: Vec<String>,
    title: Option<Value>,
    comment: Option<String>,
    code: Option<Code>,
    channel_id: Option<Value>,
    user_id: Option<Value>,
    allow_url_adjacent: bool,
}

/// `argv.file`: every path, as `String()` writes it.
fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
        Some(v) => vec![js::to_string(Some(v))],
        None => Vec::new(),
    }
}

/// The upload handler's argv.
fn upload_args(argv: &Argv) -> UploadArgs {
    UploadArgs {
        target: argv.str("target").unwrap_or_default().to_string(),
        file_paths: strings(argv.get("file")),
        title: truthy(argv, "title"),
        // `--comment` given twice is joined as `String()` does: the URL guard
        // reads it as text.
        comment: truthy(argv, "comment").map(|v| js::to_string(Some(&v))),
        code: code_of(argv).ok().flatten(),
        channel_id: truthy(argv, "channel-id"),
        user_id: truthy(argv, "user-id"),
        allow_url_adjacent: js::truthy(argv.get("allow-url-adjacent")),
    }
}

/// The `upload` handler: `--as-bot` uploads with the bot token (and no
/// cookie), else the token and cookie of the workspace.
pub fn upload(ready: &Ready, argv: &Argv) -> ! {
    let a = upload_args(argv);
    let api = match Api::new(&ready.cfg) {
        Ok(api) => api,
        Err(e) => cli::fail_with(e),
    };
    let (token, cookie) = if js::truthy(argv.get("as-bot")) {
        match ready.bot_token.clone() {
            Some(b) => (b, None),
            None => {
                out::err("Error: --as-bot needs a bot token (SLACK_BOT_TOKEN)");
                out::exit(1)
            }
        }
    } else {
        ready.tok();
        (ready.token.clone().unwrap_or_default(), ready.cookie.clone().filter(|c| !c.is_empty()))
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
    /// The title as the TypeScript holds it (the array of a --title given
    /// twice for one file).
    title: Value,
    size_fmt: String,
}

/// ts/slack.ts openDm, for a --user-id given twice: the array goes into
/// the JSON body as it is.
fn open_dm_value(api: &Api, token: &str, user_id: &Value, cookie: Option<&str>) -> Result<String, Fail> {
    out::commit_write("conversations.open");
    let resp = api.post(token, "conversations.open", &json!({ "users": user_id }), cookie)?;
    let id = js::get(js::get(Some(&resp), "channel"), "id");
    if !js::truthy(id) {
        return Err(Fail::Error(format!("Failed to open DM with user {}", js::to_string(Some(user_id)))));
    }
    Ok(js::to_string(id))
}

/// `statSync(fp).size`.
fn stat_size(fp: &str) -> Result<u64, Stop> {
    std::fs::metadata(fp).map(|m| m.len()).map_err(|e| Stop::Error(fs_error(&e, "stat", fp)))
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
    let target = send::target_thread(&ready.cfg, &a.target)?;
    // `channelId` as the TypeScript holds it: the array of a --channel-id
    // given twice goes on as it is (`String()` in the code, itself in the
    // JSON body).
    let channel: Value = match (&a.channel_id, &a.user_id) {
        (Some(c), _) => c.clone(),
        (None, Some(Value::String(u))) => Value::String(resolve::open_dm(api, token, u, cookie)?),
        (None, Some(u)) => Value::String(open_dm_value(api, token, u, cookie)?),
        (None, None) => Value::String(resolve::resolve_channel(api, token, &target.r#ref, cookie)?),
    };
    let channel_id = js::to_string(Some(&channel));
    let me = self_identity(api, token, cookie)?;
    let my_id = me.as_ref().map_or("", |m| m.user_id.as_str());
    if !channel.is_string() && !my_id.is_empty() {
        return Err(Stop::Error(cli::not_a_function("channelId.startsWith", "channelId.startsWith(\"D\")").message()));
    }
    if gate::is_self_dm_channel(api, token, &channel_id, Some(my_id), cookie) {
        out::err(&format!("Warning: \"{}\" is a DM to yourself — Slack will NOT notify you of your own upload.", a.target));
    }

    let is_batch = a.file_paths.len() > 1;
    let mut files = Vec::new();
    for fp in &a.file_paths {
        let filename = basename(fp);
        let title = if is_batch { Value::String(filename.clone()) } else { a.title.clone().unwrap_or_else(|| Value::String(filename.clone())) };
        let size = stat_size(fp)?;
        files.push(Upload { fp: fp.clone(), filename, title, size_fmt: fmt_size(size as f64) });
    }

    let titles: Vec<String> = files.iter().map(|f| js::to_string(Some(&f.title))).collect();
    let mut parts: Vec<&str> = vec![&channel_id];
    for (f, title) in files.iter().zip(&titles) {
        parts.push(&f.fp);
        parts.push(title);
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
                format!("  Title: {}", titles[0]),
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
        let (file_id, permalink) = upload_file(api, token, &channel, f, target.ts.as_deref(), comment, cookie)?;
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
fn upload_file(api: &Api, token: &str, channel: &Value, f: &Upload, thread_ts: Option<&str>, comment: Option<&str>, cookie: Option<&str>) -> Result<(Value, Option<String>), Stop> {
    let size = stat_size(&f.fp)?.to_string();
    let url_resp = api.get(token, "files.getUploadURLExternal", &[("filename", &f.filename), ("length", &size)], cookie)?;
    let upload_url = js::get(Some(&url_resp), "upload_url");
    let file_id = js::get(Some(&url_resp), "file_id").cloned();
    if !js::truthy(upload_url) || !js::truthy(file_id.as_ref()) {
        return Err(Stop::Error("files.getUploadURLExternal returned no upload_url/file_id".into()));
    }
    // A URL that is not a string goes to fetch as String(url).
    let upload_url = js::to_string(upload_url);
    let file_id = file_id.unwrap_or(Value::Null);
    // Passed on: rs/src/api.rs answers every URL.
    if api::fetch_answers_itself(&upload_url) {
        return Err(Stop::HandBack);
    }
    // readFileSync of a directory fails at the read (Windows refuses the open
    // itself, in other words).
    if Path::new(&f.fp).is_dir() {
        return Err(Stop::Error("EISDIR: illegal operation on a directory, read".into()));
    }
    let data = std::fs::read(&f.fp).map_err(|e| Stop::Error(fs_error(&e, "open", &f.fp)))?;
    out::commit_write("the upload");
    let put = api.raw_post("the upload", &upload_url, "application/octet-stream", data)?;
    if !put.ok() {
        return Err(Stop::Error(format!("Upload PUT failed: {} {}", put.status, put.reason.unwrap_or_default())));
    }
    let mut body = Map::new();
    body.insert("files".into(), json!([{ "id": file_id, "title": f.title }]));
    body.insert("channel_id".into(), channel.clone());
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
        assert_eq!(cli::slice_end(5, 3.0), 3);
        assert_eq!(cli::slice_end(5, 1.5), 1);
        assert_eq!(cli::slice_end(5, -1.0), 4);
        assert_eq!(cli::slice_end(5, -9.0), 0);
        assert_eq!(cli::slice_end(5, 1e21), 5);
        assert_eq!(cli::slice_end(5, f64::NAN), 0);
        assert_eq!(pad_end("png", 7), "png    ");
        assert_eq!(pad_end("markdown", 7), "markdown");
        assert_eq!(pad_start("1.0 KB", 9), "   1.0 KB");
        assert_eq!(pad_end("😀", 3), "😀 ");
    }
}
