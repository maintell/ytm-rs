//! PO tokens: YouTube's proof that a stream URL was handed to a real client. googlevideo
//! cuts a stream off at about 1 MiB without one, whichever client asked for it.
//!
//! They can only be minted by YouTube's own BotGuard program, and that program only
//! reports the function that mints them when it runs in a real browser engine: in plain
//! Node it runs and takes a snapshot, but never hands out the minter. So the mint runs
//! in the engine the app already ships for its sign-in window (WebView2, WebKitGTK,
//! WKWebView), driven from a child process like [`crate::turnstile`]: tao and winit
//! cannot share a process.
//!
//! The child stays up between songs (a fresh browser view costs about a second) and
//! mints one token per video id it is asked for. Tokens live for hours; the parent
//! remembers them for the session, so a replayed song costs nothing.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{PageLoadEvent, WebContext, WebViewBuilder};

pub const FLAG: &str = "--pot";

/// YouTube's public BotGuard key pair, as the web client's own scripts use them
/// (yt-dlp and every PO token provider hardcodes the same two). They change rarely;
/// this is where they change.
const API_KEY: &str = "AIzaSyDyT5W0Jh49F30Pqqtyfdf7pDLFKLJoAnw";
const REQUEST_KEY: &str = "O43z0dpjhgX20SCx4KAo";

/// A page that is served from the YouTube origin, so the API calls below are same-origin
/// (`fetch` from a `null` origin is refused by CORS), and cheap: the program doesn't
/// need the site's markup around it, only the engine. The sign-in window's cookies are
/// not shared either — the child gets its own profile directory.
const PAGE: &str = "https://www.youtube.com/robots.txt";

/// Long enough for a cold WebView2 to load the page and the first challenge.
const START_TIMEOUT: Duration = Duration::from_secs(45);
/// Minting after the first one is a fetch, a run of the program and a fetch.
const MINT_TIMEOUT: Duration = Duration::from_secs(30);
/// How many ids a token is remembered for. A token is a few hundred bytes.
const CACHE_LIMIT: usize = 128;

/// What the child reports on its stdout, one line at a time.
enum Said {
    Ready,
    Token { id: String, token: String },
    Error { id: String, message: String },
}

fn parse_line(line: &str) -> Option<Said> {
    if line == "ready" {
        return Some(Said::Ready);
    }
    let (kind, rest) = line.split_once(' ')?;
    let (id, value) = rest.split_once(' ')?;
    Some(match kind {
        "token" => Said::Token { id: id.to_owned(), token: value.to_owned() },
        "error" => Said::Error { id: id.to_owned(), message: value.to_owned() },
        _ => return None,
    })
}

/// The minting child, while one is up.
struct Worker {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: Receiver<String>,
    ready: bool,
    /// When the mint being waited for started, for [`MINT_TIMEOUT`].
    since: Instant,
}

impl Drop for Worker {
    /// The window is disposable: a child left behind by a failure would keep a browser
    /// view (and its profile's lock) for nothing.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    /// Start the child; it says `ready` once its page has loaded.
    fn start(data_dir: &Path) -> anyhow::Result<Self> {
        let exe = std::env::current_exe()?;
        let mut cmd = std::process::Command::new(exe);
        crate::proxy::pass_to(&mut cmd);
        crate::login::webkit_env(&mut cmd);
        #[cfg(target_os = "linux")]
        if let Some(display) = std::env::var_os("YTM_WAYLAND_DISPLAY") {
            cmd.env("WAYLAND_DISPLAY", display).env("XDG_SESSION_TYPE", "wayland").env("GDK_BACKEND", "wayland");
        }
        let mut child = cmd
            .arg(FLAG)
            .arg(data_dir)
            .arg(crate::i18n::current())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("no stdin for the PO token child"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout for the PO token child"))?;
        if let Some(stderr) = child.stderr.take() {
            crate::login::log_stderr("PO token", stderr);
        }
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, stdin, lines, ready: false, since: Instant::now() })
    }

    /// The next thing the child says, within `deadline` of when the wait started.
    fn next(&mut self, deadline: Duration) -> anyhow::Result<Said> {
        let left = deadline.checked_sub(self.since.elapsed()).unwrap_or_default();
        match self.lines.recv_timeout(left.max(Duration::from_millis(1))) {
            Ok(line) => parse_line(&line).ok_or_else(|| anyhow::anyhow!("the PO token window said {line:?}")),
            Err(RecvTimeoutError::Timeout) => anyhow::bail!("the PO token window took too long"),
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("the PO token window went away"),
        }
    }

    fn mint(&mut self, id: &str) -> anyhow::Result<String> {
        if !self.ready {
            self.since = Instant::now();
            match self.next(START_TIMEOUT)? {
                Said::Ready => self.ready = true,
                _ => anyhow::bail!("the PO token window didn't start"),
            }
        }
        // The page is up: the mint gets its own time, whatever the start took.
        self.since = Instant::now();
        writeln!(self.stdin, "{id}")?;
        self.stdin.flush()?;
        loop {
            match self.next(MINT_TIMEOUT)? {
                Said::Token { id: got, token } if got == id => return Ok(token),
                Said::Error { id: got, message } if got == id => anyhow::bail!("{message}"),
                // Said before it failed, or about a mint that timed out.
                _ => continue,
            }
        }
    }
}

/// The child and the tokens it minted this session.
#[derive(Default)]
struct Minter {
    worker: Option<Worker>,
    tokens: HashMap<String, String>,
    /// A mint that failed, so a second song doesn't wait on a broken child again.
    failed_at: Option<Instant>,
}

static MINTER: Mutex<Option<Minter>> = Mutex::new(None);

/// The PO token bound to `binding`: a video id, for a stream URL's `pot`, or the visitor
/// data the player request carries, which is what its `serviceIntegrityDimensions` wants.
/// Mints it if this session doesn't have it yet. Blocking: callers run it off the UI
/// thread.
pub fn token(binding: &str) -> anyhow::Result<String> {
    let mut guard = MINTER.lock().unwrap();
    let minter = guard.get_or_insert_with(Minter::default);
    if let Some(token) = minter.tokens.get(binding) {
        return Ok(token.clone());
    }
    // The browser view is heavy and this runs for every new song: don't relaunch it for
    // every one if it just failed, but do try again later (a network blip passes).
    if minter.failed_at.is_some_and(|at| at.elapsed() < Duration::from_secs(300)) {
        anyhow::bail!("PO tokens are unavailable right now");
    }
    if minter.worker.is_none() {
        minter.worker = Some(Worker::start(&crate::data_dir())?);
    }
    let worker = minter.worker.as_mut().expect("just started");
    match worker.mint(binding) {
        Ok(token) => {
            if minter.tokens.len() >= CACHE_LIMIT {
                minter.tokens.clear();
            }
            minter.tokens.insert(binding.to_owned(), token.clone());
            minter.failed_at = None;
            Ok(token)
        }
        Err(e) => {
            // A child that failed may still be alive but stuck; start over next time.
            minter.worker = None;
            minter.failed_at = Some(Instant::now());
            Err(e)
        }
    }
}

/// Whether minting can work here at all: the Android build has no webview to drive
/// from a child process, so callers must not depend on it.
pub const fn available() -> bool {
    !cfg!(target_os = "android")
}

/// Entry point of the child process (`ytm-rs --pot <dir> <language>`).
pub fn child_main(data_dir: PathBuf) {
    if let Err(e) = serve(data_dir) {
        println!("error - {e:#}");
    }
}

/// The mint, run in the page. Everything stays in the page's own realm: handing the
/// program bytes from another realm is one of the ways it can tell it isn't a browser.
/// Reports through `window.ipc` (wry).
fn script(video_id: &str) -> String {
    let id = serde_json::to_string(video_id).unwrap_or_else(|_| "\"\"".to_owned());
    MINT.replace("__ID__", &id).replace("__KEY__", API_KEY).replace("__REQUEST_KEY__", REQUEST_KEY)
}

const MINT: &str = r#"(function () {
  const ID = __ID__;
  const API = 'https://www.youtube.com/api/jnn/v1';
  const HEADERS = {
    'content-type': 'application/json+protobuf',
    'x-goog-api-key': '__KEY__',
    'x-user-agent': 'grpc-web-javascript/0.1'
  };
  const say = (o) => window.ipc.postMessage(JSON.stringify(o));
  const unb64 = (s) => {
    s = s.replace(/-/g, '+').replace(/_/g, '/');
    while (s.length % 4) s += '=';
    const bin = atob(s);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  };
  const tob64url = (u) => {
    let bin = '';
    for (let i = 0; i < u.length; i++) bin += String.fromCharCode(u[i]);
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  };
  const post = async (path, body) => {
    const res = await fetch(API + path, { method: 'POST', headers: HEADERS, body: JSON.stringify(body) });
    if (!res.ok) throw new Error(path.slice(1) + ' answered ' + res.status);
    return res.json();
  };
  (async () => {
    try {
      // 1. The challenge: the program to run and the interpreter that runs it.
      const raw = await post('/Create', ['__REQUEST_KEY__']);
      let challenge = [];
      if (raw.length > 1 && typeof raw[1] === 'string') {
        challenge = JSON.parse(new TextDecoder().decode(unb64(raw[1]).map((b) => b + 97)) || '[]');
      } else if (raw.length && typeof raw[0] === 'object') {
        challenge = raw[0];
      }
      const wrappedScript = challenge[1];
      const wrappedUrl = challenge[2];
      const program = challenge[4];
      const globalName = challenge[5];
      const experiments = challenge[7];
      let interpreter = Array.isArray(wrappedScript) ? wrappedScript.find((v) => v && typeof v === 'string') : undefined;
      if (!interpreter) {
        let url = Array.isArray(wrappedUrl) ? wrappedUrl.find((v) => v && typeof v === 'string') : undefined;
        if (!url) throw new Error('no interpreter');
        if (url.indexOf('//') === 0) url = 'https:' + url;
        else if (url[0] === '/') url = 'https://www.youtube.com' + url;
        const res = await fetch(url);
        if (!res.ok) throw new Error('interpreter answered ' + res.status);
        interpreter = await res.text();
      }
      // 2. Run it, as the page does.
      (0, eval)(interpreter);
      const vm = window[globalName];
      if (!vm || typeof vm.a !== 'function') throw new Error('the program did not load');
      // 3. The snapshot, and with it (in `signals`) the function that mints. Which of the
      // two functions the program hands back is the one to call with a callback differs
      // between its versions: try both and take whichever answers.
      const signals = [];
      let handed;
      const started = await Promise.resolve(vm.a(program, (a) => { handed = a; }, true, undefined, function () {}, [[], []], undefined, false,
        [function () {}, function () {}, function () {}, function () {}, function () {}])).catch(() => undefined);
      const returned = Array.isArray(started) ? started[0] : undefined;
      const answer = await new Promise((done, fail) => {
        const take = (v) => { if (typeof v === 'string' && v.length > 100) done(v); };
        for (const fn of [handed, returned]) {
          if (typeof fn !== 'function') continue;
          try { take(fn(take, [undefined, undefined, signals, false])); } catch (e) {}
        }
        setTimeout(() => fail(new Error('the program did not answer')), 20000);
      });
      const integrity = await post('/GenerateIT', [answer, experiments]);
      if (!integrity[0]) throw new Error('no integrity token');
      if (!signals[0]) throw new Error('the program gave no minter');
      const minter = await signals[0](unb64(integrity[0]));
      if (typeof minter !== 'function') throw new Error('the minter did not start');
      const token = tob64url(await minter(new TextEncoder().encode(ID)));
      say({ id: ID, token: token });
    } catch (e) {
      say({ id: ID, error: String((e && e.message) || e) });
    }
  })();
})();"#;

enum Msg {
    /// A video id arrived on stdin.
    Want(String),
    /// stdin closed: the parent is gone.
    Eof,
    /// The page has loaded, so the mint can run.
    Loaded,
    /// The page reported.
    Said(String),
}

/// The child: a hidden browser view that mints for every id on stdin until it closes.
fn serve(data_dir: PathBuf) -> anyhow::Result<()> {
    let mut event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    // macOS: no Dock icon and no stealing the app the user is in, as the other windows do.
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let window = WindowBuilder::new()
        .with_inner_size(tao::dpi::LogicalSize::new(200.0, 100.0))
        .with_visible(false)
        .with_focused(false)
        .build(&event_loop)?;

    let proxy = event_loop.create_proxy();
    let loaded = proxy.clone();
    // Its own profile: none of the account's cookies, and nothing left behind in them.
    let mut context = WebContext::new(Some(data_dir.join("pot")));
    let webview = crate::login::build_in(
        crate::proxy::webview(WebViewBuilder::new_with_web_context(&mut context), false)
            .with_user_agent(crate::webmusic::UA)
            .with_focused(false)
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(Msg::Said(req.body().clone()));
            })
            .with_on_page_load_handler(move |ev, _| {
                if matches!(ev, PageLoadEvent::Finished) {
                    let _ = loaded.send_event(Msg::Loaded);
                }
            })
            .with_url(PAGE),
        &window,
    )?;

    let reader = event_loop.create_proxy();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            let id = line.trim().to_owned();
            if id.is_empty() {
                continue;
            }
            if reader.send_event(Msg::Want(id)).is_err() {
                return;
            }
        }
        let _ = reader.send_event(Msg::Eof);
    });

    let mut loaded = false;
    let mut queued: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    let mut minting: Option<(String, Instant)> = None;
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(200));
        match event {
            Event::UserEvent(Msg::Loaded) => {
                loaded = true;
                tell("ready");
                if let Some(id) = queued.pop_front() {
                    start(&webview, id, &mut minting);
                }
            }
            Event::UserEvent(Msg::Want(id)) => {
                if loaded && minting.is_none() {
                    start(&webview, id, &mut minting);
                } else {
                    queued.push_back(id);
                }
            }
            Event::UserEvent(Msg::Said(body)) => {
                let said: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let id = said["id"].as_str().unwrap_or_default();
                if minting.as_ref().is_some_and(|(wanting, _)| wanting == id) {
                    minting = None;
                    match said["token"].as_str() {
                        Some(token) => tell(&format!("token {id} {token}")),
                        None => tell(&format!("error {id} {}", said["error"].as_str().unwrap_or("no token"))),
                    }
                    if let Some(next) = queued.pop_front() {
                        start(&webview, next, &mut minting);
                    }
                }
            }
            Event::UserEvent(Msg::Eof) => *flow = ControlFlow::Exit,
            Event::WindowEvent { event: tao::event::WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                if let Some((id, since)) = &minting
                    && since.elapsed() > MINT_TIMEOUT
                {
                    tell(&format!("error {id} minting a PO token took too long"));
                    minting = None;
                    if let Some(next) = queued.pop_front() {
                        start(&webview, next, &mut minting);
                    }
                }
            }
            _ => {}
        }
    });
    drop(webview);
    Ok(())
}

/// One line for the parent, which reads them as they come.
fn tell(line: &str) {
    println!("{}", line.replace(['\n', '\r'], " "));
    let _ = std::io::stdout().flush();
}

/// Ask the page to mint for `id`.
fn start(webview: &wry::WebView, id: String, minting: &mut Option<(String, Instant)>) {
    match webview.evaluate_script(&script(&id)) {
        Ok(()) => *minting = Some((id, Instant::now())),
        Err(e) => tell(&format!("error {id} the window refused the script: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_line, script, Said};

    #[test]
    fn the_childs_lines_are_understood() {
        assert!(matches!(parse_line("ready"), Some(Said::Ready)));
        match parse_line("token dQw4w9WgXcQ abc.def") {
            Some(Said::Token { id, token }) => {
                assert_eq!(id, "dQw4w9WgXcQ");
                assert_eq!(token, "abc.def");
            }
            _ => panic!("a token line"),
        }
        match parse_line("error dQw4w9WgXcQ Create answered 429") {
            Some(Said::Error { id, message }) => {
                assert_eq!(id, "dQw4w9WgXcQ");
                assert_eq!(message, "Create answered 429");
            }
            _ => panic!("an error line"),
        }
        assert!(parse_line("half a line").is_none());
    }

    #[test]
    fn the_script_carries_the_id_as_json() {
        // The id goes into the script, so a quote in it must not end the string.
        assert!(script("a\"b").contains(r#"const ID = "a\"b";"#));
        assert!(!script("dQw4w9WgXcQ").contains("__ID__"));
    }
}
