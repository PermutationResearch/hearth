import json, pathlib, subprocess, urllib.request, urllib.error
out=pathlib.Path.home()/'spike-s3'; records=[]
for name,path,request,compress in [
 ('anthropic-budget','/v1/messages?beta=true',{'model':'claude-spike','stream':True,'max_tokens':7,'messages':[{'role':'user','content':'SPIKE_429 fixture'}]},False),
 ('count-tokens-unsupported','/v1/messages/count_tokens',{'model':'claude-spike','messages':[{'role':'user','content':'count fixture'}]},False),
 ('responses-zstd-synthetic','/v1/responses',{'model':'gpt-5.5','stream':True,'input':[{'role':'user','content':'synthetic zstd fixture'}],'store':False},True),
]:
 body=json.dumps(request).encode();headers={'Content-Type':'application/json','session-id':'fixture-'+name}
 if compress:
  body=subprocess.run(['zstd','-q','-c'],input=body,capture_output=True,check=True).stdout;headers['Content-Encoding']='zstd'
 req=urllib.request.Request('http://127.0.0.1:8790'+path,data=body,headers=headers)
 try:r=urllib.request.urlopen(req,timeout=10)
 except urllib.error.HTTPError as e:r=e
 record={'name':name,'origin':'synthetic stub exercise; not a CLI capture','path':path,'request_headers':headers,'request_json':request,'request_body_hex':body.hex(),'response_status':r.status,'response_headers':dict(r.headers),'response_body':r.read().decode()}
 records.append(record)
 print(name,r.status)
(out/'synthetic-fixtures.json').write_text(json.dumps(records,indent=2)+'\n')
