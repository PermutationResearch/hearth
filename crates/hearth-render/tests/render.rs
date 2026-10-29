//! The renderer with a stand-in for Chromium: a shell script that prints
//! the page it was given inside a root element carrying a height, the way
//! `--dump-dom` prints a page whose measuring script ran.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use hearth_render::{
    Chromium, Drawn, Reply, Request, Scheme, draw, read_frame, request, write_frame,
};

/// A fresh directory for one test.
fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hearth-render-test-{}-{name}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// A stand-in Chromium running `body` (sh), in `dir`.
fn fake(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("chromium");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod fake");
    path
}

/// Prints the page inside `<html data-hearth-height="321">`, and the scheme
/// it was asked for on `<body>`.
const DRAWS: &str = r#"for a; do last=$a; done
case " $* " in
  *" --blink-settings=preferredColorScheme=0 "*) s=dark ;;
  *" --blink-settings=preferredColorScheme=1 "*) s=light ;;
  *) s=none ;;
esac
printf '<html data-hearth-height="321"><head></head><body data-scheme="%s">' "$s"
cat "${last#file://}"
printf '</body></html>'"#;

fn chromium(program: PathBuf) -> Chromium {
    Chromium {
        program,
        budget: Duration::from_secs(5),
        timeout: Duration::from_secs(10),
        no_sandbox: false,
    }
}

fn page(html: &str, schemes: Vec<Scheme>) -> Request {
    Request::new(html.to_owned(), 728, schemes).expect("valid request")
}

fn drawn(reply: Reply) -> Vec<Drawn> {
    match reply {
        Reply::Drawn(d) => d,
        Reply::Error(e) => panic!("expected a drawing, got: {e}"),
    }
}

fn error(reply: Reply) -> String {
    match reply {
        Reply::Error(e) => e,
        Reply::Drawn(_) => panic!("expected an error"),
    }
}

#[test]
fn each_scheme_is_drawn_in_order_with_the_measuring_script() {
    let dir = scratch("schemes");
    let reply = draw(
        &chromium(fake(&dir, DRAWS)),
        &page("<p>Q3</p>", vec![Scheme::Dark, Scheme::Light]),
        &dir.join("work"),
    );
    let d = drawn(reply);
    assert_eq!(
        d.iter().map(|d| d.scheme).collect::<Vec<_>>(),
        vec![Scheme::Dark, Scheme::Light]
    );
    assert!(d.iter().all(|d| d.height == 321));
    assert!(d[0].dom.contains(r#"data-scheme="dark""#), "{}", d[0].dom);
    assert!(d[1].dom.contains(r#"data-scheme="light""#), "{}", d[1].dom);
    // The page as given, then Hearth's measuring script.
    let at = d[0].dom.find("<p>Q3</p>").expect("the page");
    assert!(
        d[0].dom[at..].contains("setAttribute(\"data-hearth-height\""),
        "{}",
        d[0].dom
    );
}

#[test]
fn a_page_that_takes_too_long_is_stopped_with_its_helpers() {
    let dir = scratch("slow");
    // A helper that keeps the output open, as a Chromium child could.
    let mut c = chromium(fake(&dir, "sleep 30 & sleep 30"));
    c.timeout = Duration::from_millis(500);
    let started = Instant::now();
    let e = error(draw(
        &c,
        &page("<p>x</p>", vec![Scheme::Light]),
        &dir.join("work"),
    ));
    assert!(e.contains("took longer than"), "{e}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_failed_run_quotes_chromium() {
    let dir = scratch("fails");
    let e = error(draw(
        &chromium(fake(&dir, "echo 'zygote could not start' >&2; exit 3")),
        &page("<p>x</p>", vec![Scheme::Light]),
        &dir.join("work"),
    ));
    assert!(e.contains("zygote could not start"), "{e}");
}

#[test]
fn a_page_without_a_height_is_refused() {
    let dir = scratch("noheight");
    let e = error(draw(
        &chromium(fake(&dir, "printf '<html><body></body></html>'")),
        &page("<p>x</p>", vec![Scheme::Light]),
        &dir.join("work"),
    ));
    assert!(e.contains("no height"), "{e}");
}

#[test]
fn chromium_runs_without_its_sandbox_only_when_told() {
    let dir = scratch("sandbox");
    let program = fake(
        &dir,
        r#"case " $* " in *" --no-sandbox "*) n=yes ;; *) n=no ;; esac
printf '<html data-hearth-height="90"><body data-no-sandbox="%s"></body></html>' "$n""#,
    );
    let mut c = chromium(program);
    let off = drawn(draw(&c, &page("x", vec![Scheme::Light]), &dir.join("a")));
    assert!(off[0].dom.contains(r#"data-no-sandbox="no""#));
    c.no_sandbox = true;
    let on = drawn(draw(&c, &page("x", vec![Scheme::Light]), &dir.join("b")));
    assert!(on[0].dom.contains(r#"data-no-sandbox="yes""#));
}

#[test]
fn requests_are_checked_when_made_and_when_read() {
    assert!(Request::new(String::new(), 728, vec![Scheme::Light]).is_err());
    assert!(
        Request::new(
            "x".repeat(hearth_render::MAX_HTML_BYTES + 1),
            728,
            vec![Scheme::Light]
        )
        .is_err()
    );
    assert!(Request::new("x".into(), 199, vec![Scheme::Light]).is_err());
    assert!(Request::new("x".into(), 2001, vec![Scheme::Light]).is_err());
    assert!(Request::new("x".into(), 728, vec![]).is_err());
    assert!(Request::new("x".into(), 728, vec![Scheme::Dark, Scheme::Dark]).is_err());
    assert!(Request::new("x".into(), 728, vec![Scheme::Light, Scheme::Dark]).is_ok());

    // A frame that bypasses `new` is refused the same way.
    let mut frame = Vec::new();
    write_frame(
        &mut frame,
        &serde_json::json!({"html": "x", "width": 5, "schemes": ["light"]}),
    )
    .expect("frame");
    let read = read_frame::<Request>(&mut frame.as_slice());
    assert!(read.is_err(), "{read:?}");
}

#[test]
fn a_frame_longer_than_allowed_is_refused_before_its_body_is_read() {
    let frame = u32::MAX.to_be_bytes();
    let read = read_frame::<Reply>(&mut frame.as_slice());
    assert!(read.expect_err("refused").to_string().contains("too large"));
}

#[test]
fn frame_round_trips_two_maximum_doms_with_json_escaping() {
    let dom = "\u{1}".repeat(hearth_render::MAX_DOM_BYTES);
    let reply = Reply::Drawn(vec![
        Drawn {
            scheme: Scheme::Light,
            dom: dom.clone(),
            height: 1,
        },
        Drawn {
            scheme: Scheme::Dark,
            dom,
            height: 1,
        },
    ]);
    let mut frame = Vec::new();
    write_frame(&mut frame, &reply).expect("accepted DOMs must fit in the reply frame");
    let decoded = read_frame::<Reply>(&mut frame.as_slice()).expect("reply frame must decode");
    assert_eq!(decoded, reply);
}

/// The binary as the unit runs it: the request on stdin, the reply on
/// stdout.
fn run_binary(chromium: &Path, input: &[u8]) -> (bool, Reply) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hearth-render-page"))
        .env("HEARTH_RENDER_CHROMIUM", chromium)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start hearth-render-page");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("send request");
    let out = child.wait_with_output().expect("reply");
    (
        out.status.success(),
        read_frame(&mut out.stdout.as_slice()).expect("a reply frame"),
    )
}

#[test]
fn the_binary_answers_one_request() {
    let dir = scratch("binary");
    let mut input = Vec::new();
    write_frame(&mut input, &page("<p>hi</p>", vec![Scheme::Light])).expect("frame");
    let (ok, reply) = run_binary(&fake(&dir, DRAWS), &input);
    assert!(ok);
    let d = drawn(reply);
    assert!(d[0].dom.contains("<p>hi</p>"));
}

#[test]
fn the_binary_answers_a_bad_request_with_an_error() {
    let dir = scratch("binary-bad");
    let mut input = Vec::new();
    write_frame(
        &mut input,
        &serde_json::json!({"html": "x", "width": 728, "schemes": []}),
    )
    .expect("frame");
    let (ok, reply) = run_binary(&fake(&dir, DRAWS), &input);
    assert!(!ok);
    assert!(error(reply).contains("not a valid request"));
}

#[test]
fn the_client_sends_one_request_and_reads_one_reply() {
    let dir = scratch("client");
    let socket = dir.join("render.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().expect("accept");
        let asked: Request = read_frame(&mut conn).expect("request");
        let reply = Reply::Drawn(vec![Drawn {
            scheme: asked.schemes()[0],
            dom: asked.html().to_owned(),
            height: 80,
        }]);
        write_frame(&mut conn, &reply).expect("reply");
    });
    let reply = request(
        &socket,
        &page("<b>x</b>", vec![Scheme::Dark]),
        Duration::from_secs(5),
    )
    .expect("round trip");
    server.join().expect("server");
    assert_eq!(
        reply,
        Reply::Drawn(vec![Drawn {
            scheme: Scheme::Dark,
            dom: "<b>x</b>".into(),
            height: 80
        }])
    );
}
