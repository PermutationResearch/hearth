#!/usr/bin/env python3
import hashlib,json,pathlib,subprocess,sys
case=sys.argv[1]
root=pathlib.Path('/Users/cno/hearth-wt/heartbox-standalone/crates/hearth-control/src/heartbox')
e=pathlib.Path('/private/tmp/heartbox-standalone-design')
p=root/({'python-guards':'scripts.rs','deadline':'http.rs'}.get(case,'runtime.rs'))
before=p.read_bytes();text=before.decode();attempts=1;limit=150
if case=='python-guards':
 old="if not resolved.is_relative_to(root) or '.git' in resolved.relative_to(root).parts:"
 assert text.count(old)==1;text=text.replace(old,'if not resolved.is_relative_to(root):')
 old='            "-I".into(),\n';assert text.count(old)==1;text=text.replace(old,'')
 selected='guest::'
elif case=='deadline':
 old='if matches!(deadline, Deadline::Configured) {';assert text.count(old)==1
 text=text.replace(old,'if false && matches!(deadline, Deadline::Configured) {')
 selected='configured_http_deadline_retry_preserves_the_admitted_operation'
elif case=='collection':
 old='''        let error = self
            .validate_output(session, command, &output)
            .await
            .err()
            .map(|e| e.to_string());
        Ok((output, error))'''
 assert text.count(old)==1
 text=text.replace(old,'        self.validate_output(session, command, &output).await?;\n        Ok((output, None))')
 selected='failed_collection_keeps_its_observed_exit_and_diagnostic_bytes'
elif case=='join':
 start=text.index('    pub async fn shutdown(')
 tail=text[start:];begin=tail.index('                if let Err(error) = task.await {')
 end=tail.index('\n                }',begin)+len('\n                }')
 old=tail[begin:end]
 assert 'join_error' in old
 tail=tail[:begin]+'                task.await.map_err(|error| Error::Internal(format!("Heartbox task join: {error}")))?;'+tail[end:]
 text=text[:start]+tail;attempts=3
 selected='shutdown::shutdown_joins_remaining_cleanup_before_returning_an_execution_panic'
elif case=='supervision':
 start=text.index('        let output = {\n');end=text.index('        // Capture remains evidence',start)
 old='''        let mut tick = tokio::time::interval(Duration::from_millis(200));
        let output = loop {
            tokio::select! {
                result=&mut execution => break result?,
                _=cancel.changed() => {
                    let _=signal.send(true);
                    let mut output=execution.await?; output.cancelled=true; output.status=None; break output;
                },
                _=tick.tick() => {
                    if self.check(session, command, cancel).await.is_err() {
                        let _=signal.send(true);
                        let mut output=execution.await?; output.cancelled=true; output.status=None; break output;
                    }
                }
            }
        };
'''
 text=text[:start]+old+text[end:];limit=100
 selected='supervision::execution_completes_while_supervision_waits_for_its_admission_transaction'
else:raise SystemExit('unknown case')
assert text.encode()!=before
sha=lambda b:hashlib.sha256(b).hexdigest()
r={'case':case,'source':str(p),'original_sha256':sha(before),'mutated_sha256':sha(text.encode()),'attempts':[]}
try:
 p.write_text(text)
 for n in range(1,attempts+1):
  log=e/f'proof-{case}-red-{n}.log'
  cmd=[sys.executable,str(e/'run-private-cargo.py'),'--log',str(log),'--timeout-secs',str(limit),'test','-p','hearth-control','--test','heartbox_runtime','--offline','--locked','-j','1',selected,'--','--test-threads=1','--nocapture']
  result=subprocess.run(cmd)
  r['attempts'].append({'number':n,'exit':result.returncode,'log':str(log)})
  if result.returncode:break
finally:
 p.write_bytes(before);r['restored_sha256']=sha(p.read_bytes());r['restored_exactly']=p.read_bytes()==before
 (e/f'proof-{case}.json').write_text(json.dumps(r,indent=2)+'\n')
 assert r['restored_exactly']
print(json.dumps(r,indent=2))
raise SystemExit(0 if any(x['exit'] for x in r['attempts']) else 1)
