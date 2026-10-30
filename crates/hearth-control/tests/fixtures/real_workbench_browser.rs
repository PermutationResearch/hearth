//! A loopback-only page in the actual guest, called through admitted MCP tools.
use super::lab::Lab;
use super::model::Reply;
use hearth_control::sshexec::quote;
use serde_json::{Value, json};

pub async fn qualify(lab: &mut Lab) {
    let root = format!("{}/browser", lab.root);
    let server = format!("{root}/site.py");
    let app = lab.app();
    lab.command(&format!(
        "mkdir -m 700 -- {}\nprintf %s {} > {}",
        quote(&root),
        quote(SERVER),
        quote(&server)
    ))
    .await;
    lab.start_process(format!(
        "exec python3 -I {} {}",
        quote(&server),
        quote(&root)
    ))
    .await;
    let ready = format!(
        "for i in $(seq 1 120); do if test -f {}/port; then cat {}/port; exit 0; fi; sleep 0.25; done; exit 92",
        quote(&root),
        quote(&root)
    );
    let port = String::from_utf8(lab.command(&ready).await)
        .unwrap()
        .trim()
        .parse::<u16>()
        .expect("owned guest loopback HTTP port");
    let origin = format!("http://127.0.0.1:{port}");
    let plan = json!({"format":"hearth.integration.v1","id":"native_search","description":"Read the owned native guest loopback fixture","origins":[origin],
        "inputSchema":{"type":"object","properties":{"query":{"type":"string","maxLength":64}},"required":["query"],"additionalProperties":false},
        "outputSchema":{"type":"object","properties":{"rows":{"type":"array","items":{"type":"string","maxLength":128},"minItems":1,"maxItems":4}},"required":["rows"],"additionalProperties":false},
        "actions":[{"kind":"navigate","url":{"origin":origin,"path":"/search","query":{"q":{"input":"query"}}}},{"kind":"extract","field":"rows","selector":{"testId":"result"},"maxChars":128,"maxItems":4}]});
    let factory = lab
        .config
        .integration
        .as_ref()
        .unwrap()
        .factory_command
        .clone();
    let draft_script = format!(
        "printf %s {} > {}/plan.json\n{} draft --root {}/integrations --plan {}/plan.json --minter 'native fixture'",
        quote(&plan.to_string()),
        quote(&root),
        factory,
        quote(&root),
        quote(&root)
    );
    let draft: Value = serde_json::from_slice(&lab.command(&draft_script).await)
        .expect("guest factory draft JSON");
    let artifact = draft["directory"].as_str().unwrap().to_string();
    let digest = draft["digest"].as_str().unwrap().to_string();
    let refusal=lab.command(&format!("set +e\n{} call --artifact {} --input '{}' > {}/unapproved.out 2> {}/unapproved.err\nstatus=$?\nset -e\ntest \"$status\" -ne 0\npython3 -I -c 'import json,sys; p=json.load(open(sys.argv[1])); assert p[\"error\"][\"code\"]==\"APPROVAL_REQUIRED\"; print(\"approval-refused-before-browser\")' {}/unapproved.err",factory,quote(&artifact),r#"{"query":"unapproved"}"#,quote(&root),quote(&root),quote(&root))).await;
    assert!(
        String::from_utf8(refusal)
            .unwrap()
            .contains("approval-refused-before-browser")
    );
    lab.command(&format!(
        "{} approve --artifact {} --sha {} --operator 'native qualification fixture'",
        factory,
        quote(&artifact),
        quote(&digest)
    ))
    .await;
    lab.evidence.checkpoint("guest_fixture_artifact_approved",json!({"origin":origin,"artifact":artifact,"digest":digest,"public_read_only":true,"unapproved_refused":true}));
    lab.model.script([
        Reply::Tool {
            id: "native-alpha".into(),
            arguments: json!({"artifact":artifact,"input":{"query":"alpha"}}),
        },
        Reply::Tool {
            id: "native-beta".into(),
            arguments: json!({"artifact":artifact,"input":{"query":"beta"}}),
        },
        Reply::Text("Both approved native calls returned their parameterized results.".into()),
    ]);
    let thread = lab
        .thread("Call the approved native integration twice with different inputs.")
        .await;
    lab.wait_thread(thread, "waiting_approval").await;
    assert_eq!(
        request_log(lab, &root).await,
        Vec::<String>::new(),
        "no browser call before person approval"
    );
    app.threads
        .decide(&app.control, &lab.who, thread, "native-alpha", true)
        .await
        .unwrap();
    lab.wait_thread(thread, "waiting_approval").await;
    let calls = app
        .threads
        .tool_calls(&app.control, &lab.who, thread)
        .await
        .unwrap();
    assert!(
        calls
            .iter()
            .any(|call| call["call_id"] == "native-beta" && call["state"] == "pending_approval"),
        "{calls:?}"
    );
    assert_eq!(request_log(lab, &root).await, vec!["alpha"]);
    app.threads
        .decide(&app.control, &lab.who, thread, "native-beta", true)
        .await
        .unwrap();
    lab.wait_thread(thread, "idle").await;
    assert_eq!(request_log(lab, &root).await, vec!["alpha", "beta"]);
    let (events, _) = app
        .threads
        .subscribe(&app.control, &lab.who, thread, 0)
        .await
        .unwrap();
    for (id, expected) in [("native-alpha", "alpha"), ("native-beta", "beta")] {
        let result = events
            .iter()
            .find(|e| e.kind == "tool.result" && e.payload["call_id"] == id)
            .expect("actual native tool result journal");
        assert_eq!(result.payload["is_error"], false, "{:?}", result.payload);
        let output: Value =
            serde_json::from_str(result.payload["output"].as_str().unwrap()).unwrap();
        assert_eq!(
            output,
            json!({"rows":[format!("native result {expected}")]})
        );
    }
    lab.evidence.checkpoint("admitted_native_parameterized_calls",json!({"thread":thread,"calls":app.threads.tool_calls(&app.control,&lab.who,thread).await.unwrap(),"requests":request_log(lab,&root).await,"results":events.iter().filter(|e|e.kind=="tool.result").collect::<Vec<_>>()}));
    let marker = format!("{root}/browser-pids.json");
    lab.model.script([Reply::Tool {
        id: "native-cancel".into(),
        arguments: json!({"artifact":artifact,"input":{"query":"wait"}}),
    }]);
    let cancel_thread = lab
        .thread("Start the owned slow native fixture operation for cancellation.")
        .await;
    lab.wait_thread(cancel_thread, "waiting_approval").await;
    app.threads
        .decide(&app.control, &lab.who, cancel_thread, "native-cancel", true)
        .await
        .unwrap();
    let observe = format!(
        "for i in $(seq 1 120); do if test -s {}; then cat {}; exit 0; fi; sleep 0.25; done; exit 93",
        quote(&marker),
        quote(&marker)
    );
    let pids: Value = serde_json::from_slice(&lab.command(&observe).await)
        .expect("guest browser process observation");
    assert!(
        !pids.as_array().unwrap().is_empty(),
        "actual served MCP/browser processes must be observed before cancellation"
    );
    app.threads
        .cancel(&app.control, &lab.who, cancel_thread)
        .await
        .unwrap();
    // User cancellation returns the thread to idle; the tool result retains
    // uncertain dispatch and requires reconciliation before another call.
    lab.wait_thread(cancel_thread, "idle").await;
    let (cancel_events, _) = app
        .threads
        .subscribe(&app.control, &lab.who, cancel_thread, 0)
        .await
        .unwrap();
    let result = cancel_events
        .iter()
        .find(|e| e.kind == "tool.result" && e.payload["call_id"] == "native-cancel")
        .unwrap();
    assert_eq!(result.payload["reconciliation_required"], true);
    assert_eq!(result.payload["state"], "cancelled");
    let check = format!("python3 -I -c {} {}", quote(PIDS_GONE), quote(&marker));
    lab.command(&check).await;
    assert_eq!(
        request_log(lab, &root).await,
        vec!["alpha", "beta", "wait"],
        "no automatic replay after uncertain cancellation"
    );
    lab.evidence.checkpoint("native_browser_cancel_joined",json!({"thread":cancel_thread,"observed_pids":pids,"tool_result":result,"requests":request_log(lab,&root).await,"tracked_processes_absent":true}));
}
async fn request_log(lab: &Lab, root: &str) -> Vec<String> {
    let script = format!(
        "python3 -I -c 'import json,pathlib,sys; p=pathlib.Path(sys.argv[1]); print(json.dumps(p.read_text().splitlines() if p.exists() else []))' {}",
        quote(&format!("{root}/requests"))
    );
    serde_json::from_slice(&lab.command(&script).await).unwrap()
}
const PIDS_GONE: &str = r#"import json,os,sys,time
pids=json.load(open(sys.argv[1]))
for _ in range(120):
    remaining=[]
    for pid in pids:
        try: os.kill(pid,0); remaining.append(pid)
        except ProcessLookupError: pass
    if not remaining: print('all owned browser processes gone'); break
    time.sleep(.25)
else: raise SystemExit('owned native browser processes remain: '+str(remaining))
"#;
const SERVER: &str = r#"import html,http.server,json,os,pathlib,sys,time,urllib.parse
root=pathlib.Path(sys.argv[1])
def browser_pids():
    parents={}; roots=set()
    for p in pathlib.Path('/proc').iterdir():
        if not p.name.isdigit(): continue
        try:
            args=(p/'cmdline').read_bytes().split(b'\0')
            status=(p/'stat').read_text().rsplit(')',1)[1].split()
            parents[int(p.name)]=int(status[1])
            if any(a.endswith(b'/hearth-integrations.mjs') for a in args) and b'serve' in args and any(str(root).encode() in a for a in args): roots.add(int(p.name))
        except (OSError,ValueError): pass
    owned=set(roots)
    while True:
        more={pid for pid,parent in parents.items() if parent in owned}
        if more<=owned: return sorted(owned)
        owned|=more
class Site(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        url=urllib.parse.urlsplit(self.path)
        if url.path!='/search': self.send_error(404); return
        query=urllib.parse.parse_qs(url.query).get('q',[''])[0]
        with (root/'requests').open('a') as f: f.write(query+'\n'); f.flush(); os.fsync(f.fileno())
        if query=='wait':
            (root/'browser-pids.json').write_text(json.dumps(browser_pids()))
            time.sleep(120)
        body=('<main data-testid="result">native result '+html.escape(query)+'</main>').encode()
        try:
            self.send_response(200); self.send_header('Content-Type','text/html'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)
        except (BrokenPipeError,ConnectionResetError): pass
class Server(http.server.ThreadingHTTPServer): daemon_threads=True
server=Server(('127.0.0.1',0),Site)
(root/'port').write_text(str(server.server_port))
server.serve_forever()
"#;
