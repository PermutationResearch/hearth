#!/usr/bin/env python3
"""Three independent closed-window source inversions, always restored exactly."""
import hashlib,json,pathlib,re,subprocess,sys
root=pathlib.Path('/private/tmp/heartbox-phase2-design')
p=pathlib.Path('/Users/cno/hearth-wt/heartbox-standalone/crates/hearth-control/src/heartbox/publisher.rs')
before=p.read_bytes();text=before.decode();inversions=[]
old='matches!(current.state.as_str(), "preparing" | "verified")'
new='matches!(current.state.as_str(), "preparing" | "verified" | "reconciling")'
assert text.count(old)==1;text=text.replace(old,new);inversions.append({'behavior':'effect phase excludes observer ownership','before':old,'after':new})
a=text.index('        let verification = match integrator\n');b=text.index('        let verified = match verification {',a)
old=text[a:b];new='        let verification = integrator.verify_outcome(candidate, &p.project.verification).await?;\n'
text=text[:a]+new+text[b:];inversions.append({'behavior':'joined prepublication verification refusal is terminal conflict','before':old,'after':new})
a=text.index('            PublicationOutcome::Refused { exit_code } => {')
b=text.index('\n            }\n        }\n        let result = integrator.reconcile',a)+len('\n            }')
old=text[a:b];new='''            PublicationOutcome::Refused { exit_code } => {
                return Err(Error::Host(format!("removed known refusal classification {exit_code}")));
            }'''
text=text[:a]+new+text[b:];inversions.append({'behavior':'joined preintent publication refusal releases target','before':old,'after':new})
expected={'publication_cases::an_old_effect_cannot_execute_after_another_instance_claims_observation','publication_cases::known_dirty_checkout_refusal_preserves_edits_and_is_terminal_conflict','publication_cases::verification_that_edits_the_candidate_cannot_publish_even_when_it_exits_zero'}
sha=lambda b:hashlib.sha256(b).hexdigest()
receipt={'source':str(p),'original_sha256':sha(before),'mutated_sha256':sha(text.encode()),'inversions':inversions,'expected_failures':sorted(expected)}
(root/'publisher-proof-original.rs').write_bytes(before)
try:
 p.write_text(text)
 log=root/'publication-proof-red.log'
 command=[sys.executable,'/private/tmp/heartbox-standalone-design/run-private-cargo.py','--log',str(log),'--timeout-secs','300','test','-p','hearth-control','--test','heartbox_review','--offline','--locked','-j','1','publication_cases::','--','--test-threads=1','--nocapture']
 result=subprocess.run(command);receipt['cargo_exit']=result.returncode
 output=log.read_text();observed=set(re.findall(r'^    (publication_cases::[a-z_]+)$',output,re.M))
 receipt['observed_failures']=sorted(observed);receipt['log']=str(log)
 receipt['established']=result.returncode==101 and observed==expected and '6 passed; 3 failed;' in output
finally:
 p.write_bytes(before);receipt['restored_sha256']=sha(p.read_bytes());receipt['restored_exactly']=p.read_bytes()==before
 (root/'publication-regression-proof-manifest.json').write_text(json.dumps(receipt,indent=2)+'\n')
 assert receipt['restored_exactly']
print(json.dumps({k:v for k,v in receipt.items() if k!='inversions'},indent=2))
raise SystemExit(0 if receipt.get('established') else 1)
