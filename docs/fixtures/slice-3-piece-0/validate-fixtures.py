#!/usr/bin/env python3
"""Check captured joins and response usage without running a CLI or provider."""
import json,pathlib,subprocess,sys
p=pathlib.Path(sys.argv[1]);r=json.loads((p/'requests.json').read_text());events=json.loads((p/'otlp-events.json').read_text())
for f in p.glob('*.json'):json.loads(f.read_text())
def attrs(e):return {a['key']:next(iter(a['value'].values())) for a in e['attributes']}
es=[attrs(e) for row in events for rl in row['json']['resourceLogs'] for sl in rl['scopeLogs'] for e in sl['logRecords']]
matched=0
for e in es:
 if e.get('event.name')=='api_request':
  seq=int(e['request_id'].removeprefix('req_spike_'));request=next(x for x in r if x['seq']==seq)
  h={k.lower():v for k,v in request['headers'].items()};assert h['x-claude-code-session-id']==e['session.id'];assert 'x-client-request-id' not in h;matched+=1
assert matched,'No Claude request-id/session join was checked'
cx=next(e for e in es if e.get('event.name')=='codex.conversation_starts')
cxr=next(x for x in r if x['probe']=='cx-plain');h={k.lower():v for k,v in cxr['headers'].items()}
assert h['session-id']==h['thread-id']==h['x-client-request-id']==cx['conversation.id']
assert cxr['encoding']=='identity' and cxr['json']['store'] is False
assert any(e.get('event.name')=='codex.user_prompt' and e.get('prompt')=='[REDACTED]' for e in es)
assert any(e.get('event.name')=='codex.user_prompt' and 'SPIKE_CONTENT' in e.get('prompt','') for e in es)
assert any(e.get('event.name')=='tool_result' and 'tool_input' in e for e in es)
assert any(e.get('event.name')=='codex.tool_result' and 'arguments' in e and 'output' in e for e in es)
for prefix in ('cc','cx'):
 error=next(x for x in r if x['probe']==prefix+'-429');assert error['status']==429
texts=[]
for x in r:
 s=x.get('scripted_sse','')
 if s:
  data=[json.loads(line[6:]) for line in s.splitlines() if line.startswith('data: ')]
  texts+=data
assert any(x['type']=='message_delta' and x['usage']['output_tokens']==7 for x in texts)
assert any(x['type']=='response.completed' and x['response']['usage']['output_tokens']==7 for x in texts)
assert any(x['type']=='response.output_item.done' and x['item']['type']=='function_call' for x in texts)
synthetic=json.loads((p/'synthetic-fixtures.json').read_text())
z=next(x for x in synthetic if x['name']=='responses-zstd-synthetic')
raw=subprocess.run(['zstd','-dq','-c'],input=bytes.fromhex(z['request_body_hex']),capture_output=True,check=True).stdout
assert json.loads(raw)==z['request_json']
nix=next(x for x in r if x['probe']=='nix-cc-tool-ttl' and x['note']=='text')
assert any(c.get('type')=='tool_result' and c.get('is_error') is False and c.get('content')=='spike-ok' for m in nix['json']['messages'] if isinstance(m.get('content'),list) for c in m['content'])
probes=json.loads((p/'probes.json').read_text());assert next(x for x in probes if x['probe']=='nix-cc-tool-ttl')['helper_runs']>1
assert next(x for x in probes if x['probe']=='nix-cx-plain')['exit']==0
v=json.loads((p/'vsock-results.json').read_text());assert sum(x.get('passed') is True for x in v)==3
assert all(x['status']==204 for x in v if x['probe']=='firecracker-put')
outputs=json.loads((p/'probe-outputs.json').read_text())
assert 'code 101' in next(e['output'] for e in es if e.get('event.name')=='codex.tool_result')
assert '"exit_code":0' in outputs['cx-refresh'] and 'spike-ok' in outputs['cx-refresh']
assert 'ChatGPT login is disabled' in outputs['cx-login']
assert 'Opening browser to sign in' in outputs['cc-login']
assert 'code_challenge=' not in json.dumps(outputs)
print(f'PASS: {len(r)} request fixtures, {len(events)} OTLP examples; joins, errors, SSE usage, zstd, vsock and probe outputs checked')
