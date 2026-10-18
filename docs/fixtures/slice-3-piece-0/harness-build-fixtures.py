#!/usr/bin/env python3
"""Produce small redacted protocol evidence from the piece-0 recordings."""
import copy, hashlib, json, pathlib, re, shutil, sys
src=pathlib.Path(sys.argv[1]); dest=pathlib.Path(sys.argv[2]); dest.mkdir(parents=True,exist_ok=True)
rec=src/'rec-ubuntu'
def lines(p):return [json.loads(l) for l in p.read_text().splitlines()]
gateway=lines(rec/'gateway.jsonl');otlp=lines(rec/'otlp.jsonl');probes=lines(rec/'probes.jsonl')
def dump(name,obj): (dest/name).write_text(json.dumps(obj,indent=2,ensure_ascii=False)+'\n')
# System prompts, descriptions and schemas are distribution-specific boilerplate,
# not the fields under test. Original body digests preserve capture provenance.
def scrub_request(x):
 x=copy.deepcopy(x)
 for k in ('instructions','system'):
  if k in x:x[k]='[REDACTED CLI SYSTEM INSTRUCTIONS]'
 if isinstance(x.get('metadata',{}).get('user_id'),str):
  try:
   uid=json.loads(x['metadata']['user_id']);uid.pop('device_id',None);uid.pop('account_uuid',None);x['metadata']['user_id']=json.dumps(uid)
  except ValueError:x['metadata']['user_id']='[REDACTED]'
 for t in x.get('tools',[]):
  if 'description' in t:t['description']='[REDACTED TOOL DESCRIPTION]'
  for k in ('input_schema','parameters'):
   if k in t:t[k]={'type':'object','description':'[REDACTED SCHEMA]'}
 for key in ('messages','input'):
  for m in x.get(key,[]):
   if not isinstance(m,dict):continue
   if m.get('role') in ('system','developer'):m['content']='[REDACTED CLI SYSTEM INSTRUCTIONS]'
   content=m.get('content')
   if isinstance(content,list):
    for c in content:
     if isinstance(c,dict) and isinstance(c.get('text'),str) and len(c['text'])>700:
      c['text']='[REDACTED CONTEXT]'
   elif isinstance(content,str) and len(content)>700:m['content']='[REDACTED CONTEXT]'
 return x
selected={'cc-plain','cc-tool-fixed','cc-401','cc-429','cc-content-expiry','cx-plain','cx-401','cx-429','cx-tool','cx-refresh','cx-system-content-pin','nix-cx-plain','nix-cc-tool-ttl'}
requests=[]
for p in probes:
 if p['probe'] not in selected:continue
 a,b=p['gateway_rows']
 for row in gateway[a-1:b]:
  if row['method']!='POST' or not any(s in row['path'] for s in ('/messages','/responses')):continue
  r=copy.deepcopy(row);r['probe']=p['probe']
  body=rec/'bodies'/f'{r["seq"]:05d}.bin'
  r['original_body_sha256']=hashlib.sha256(body.read_bytes()).hexdigest()
  r['json']=scrub_request(r['json'])
  r['redaction']='Instructions/context, tool descriptions and schemas replaced; original_body_sha256/body_len describe original bytes. Not a byte-exact capture.'
  reply=rec/'bodies'/f'{r["seq"]:05d}.reply.json'
  stream=rec/'bodies'/f'{r["seq"]:05d}.sse'
  if reply.exists():r['scripted_response']=json.loads(reply.read_text())
  if stream.exists():r['scripted_sse']=stream.read_text()
  requests.append(r)
dump('requests.json',requests)
# Keep one example per event/content level, preserving OTLP envelope and types.
events=[];seen=set();metrics=[]
for row in otlp:
 for rl in (row.get('json') or {}).get('resourceLogs',[]):
  for sl in rl.get('scopeLogs',[]):
   for event in sl.get('logRecords',[]):
    attrs={a['key']:a['value'] for a in event.get('attributes',[])}
    name=attrs.get('event.name',{}).get('stringValue','')
    prompt=attrs.get('prompt',{}).get('stringValue')
    content=('visible' if prompt and prompt not in ('[REDACTED]','<REDACTED>') else 'default')
    if 'tool_input' in attrs:content='tool-input'
    key=(name,content)
    if not name or key in seen:continue
    seen.add(key); e=copy.deepcopy(event)
    e['attributes']=[a for a in e.get('attributes',[]) if a['key'] not in ('user.id','user.email','user.account_id','organization.id')]
    resource=copy.deepcopy(rl.get('resource',{}))
    resource['attributes']=[a for a in resource.get('attributes',[]) if a['key']!='host.name']
    events.append({'source_otlp_seq':row['seq'],'content':content,'json':{'resourceLogs':[{'resource':resource,'scopeLogs':[{'scope':sl.get('scope',{}),'logRecords':[e]}]}]}})
 for rm in (row.get('json') or {}).get('resourceMetrics',[]):
  if not metrics:metrics.append(copy.deepcopy(rm))
def drop_identity(x):
 if isinstance(x,list):return [drop_identity(v) for v in x if not isinstance(v,dict) or v.get('key') not in ('user.id','user.email','user.account_id','organization.id','host.name')]
 if isinstance(x,dict):return {k:drop_identity(v) for k,v in x.items()}
 return x
dump('otlp-events.json',events);dump('otlp-metrics.json',drop_identity({'resourceMetrics':metrics}))
# Login outputs may contain ephemeral OAuth state/challenge; omit URLs entirely.
outputs={}
for p in probes:
 f=rec/'probes'/(p['probe']+'.out')
 if f.exists():
  s=f.read_text();s=re.sub(r'https://claude\.com/cai/oauth/authorize\?\S+','[REDACTED OAUTH AUTHORIZATION URL]',s)
  outputs[p['probe']]=s
# Probe wrapper exit may mask child failures in early probes; preserve it verbatim.
dump('probes.json',probes);dump('probe-outputs.json',outputs)
for name in ('vsock-results.json','synthetic-fixtures.json'):
 if (src/name).exists():shutil.copy2(src/name,dest/name)
for name in ('nixos-versions.out','claude-nixos-wrapper','codex-pinned-requirements.toml','claude-content-settings.json','nixos-first-boot-timeout.log'):
 if (src/name).exists():shutil.copy2(src/name,dest/name)
shutil.copy2(__file__, dest/'harness-build-fixtures.py')
# Save the actual responder and helper stand-in as provenance, not production code.
harness=dest/'harness';harness.mkdir(exist_ok=True)
for name in ('gateway.py','probe.sh','claude-managed.py','codex-config.sh','hearth-token','vsock-probe.py','stub-fixtures.py','ubuntu-next.sh','ubuntu-final.sh','ubuntu-content-system.sh','nixos-setup.sh','nixos-run.sh'):
 if (src/name).exists():shutil.copy2(src/name,harness/name)
# Saved console/version text uses LF and has no trailing whitespace; raw files stay untouched.
for name in ('nixos-first-boot-timeout.log','nixos-versions.out'):
 p=dest/name
 if p.exists():p.write_text('\n'.join(line.rstrip() for line in p.read_text().splitlines()).rstrip()+'\n')
print(json.dumps({'requests':len(requests),'event_examples':len(events),'probes':len(probes)}))
