#!/usr/bin/env python3
"""Manual Firecracker preboot vsock spike; only uses ubu2's isolated disk."""
import concurrent.futures, http.client, json, os, pathlib, socket, subprocess, time
root=pathlib.Path('/var/lib/hearth-spike')
out=pathlib.Path('/home/cno.guest/spike-s3')
api=str(root/'machines/ubu2/api.sock')
uds=str(root/'machines/ubu2/vsock.sock')
config=json.loads((root/'machines/ubu2/vm.json').read_text())
results=[]
def record(name,**kw):
 r={'probe':name,**kw}; results.append(r); print(json.dumps(r),flush=True)
def run(args,**kwargs):
 return subprocess.run(args,text=True,capture_output=True,check=True,**kwargs).stdout.strip()
def ssh(cmd):
 return run(['ssh','-i',str(root/'keys/operator_ed25519'),'-o',f'UserKnownHostsFile={root}/machines/ubu2/known_hosts','-o','StrictHostKeyChecking=yes','-o','BatchMode=yes','-o','ConnectTimeout=5','root@172.30.0.6',cmd],timeout=90)
class UnixHTTP(http.client.HTTPConnection):
 def connect(self):
  self.sock=socket.socket(socket.AF_UNIX); self.sock.settimeout(15); self.sock.connect(api)
def put(path,data):
 c=UnixHTTP('localhost');c.request('PUT',path,json.dumps(data),{'Content-Type':'application/json'});r=c.getresponse();body=r.read().decode();c.close()
 record('firecracker-put',path=path,status=r.status,body=body)
 if r.status!=204: raise RuntimeError(body)
proc=None
try:
 run(['ip','tuntap','add','dev','hth1','mode','tap'])
 run(['ip','addr','add','172.30.0.5/30','dev','hth1'])
 run(['ip','link','set','dev','hth1','up'])
 for p in (api,uds,uds+'_8791'):
  try: os.unlink(p)
  except FileNotFoundError: pass
 log=open(out/'vsock-serial.log','w')
 proc=subprocess.Popen(['firecracker','--api-sock',api],stdout=log,stderr=log,start_new_session=True)
 for _ in range(100):
  if os.path.exists(api):break
  time.sleep(.1)
 for key in ('boot-source','machine-config'): put('/'+key,config[key])
 for d in config['drives']:put('/drives/'+d['drive_id'],d)
 for n in config['network-interfaces']:put('/network-interfaces/'+n['iface_id'],n)
 put('/vsock',{'guest_cid':42,'uds_path':uds})
 put('/actions',{'action_type':'InstanceStart'})
 for _ in range(100):
  try:
   with socket.create_connection(('172.30.0.6',22),timeout=1):break
  except OSError:time.sleep(.5)
 else:raise RuntimeError('SSH did not become reachable')
 record('guest-vsock-device',output=ssh('uname -r; test -c /dev/vsock && echo /dev/vsock-present; socat -V | head -2'))
 listener=socket.socket(socket.AF_UNIX);listener.bind(uds+'_8791');listener.listen();listener.settimeout(30)
 def echo_host():
  conn,_=listener.accept();conn.settimeout(10);data=conn.recv(4096);conn.sendall(b'host:'+data);conn.close();return data.decode()
 with concurrent.futures.ThreadPoolExecutor() as ex:
  future=ex.submit(echo_host)
  reply=ssh("printf 'guest-to-host\\n' | timeout 10 socat - VSOCK-CONNECT:2:8791")
  sent=future.result(timeout=30)
 record('vsock-guest-to-host',sent=sent,reply=reply,passed=reply=='host:guest-to-host')
 listener.close()
 # An HTTP gateway request through a guest loopback TCP-to-vsock relay.
 def gateway_host():
  listener=socket.socket(socket.AF_UNIX);listener.bind(uds+'_8792');listener.listen();listener.settimeout(30)
  conn,_=listener.accept();conn.settimeout(10);data=conn.recv(8192)
  body=b'{"vsock":"gateway-ok"}'
  conn.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: '+str(len(body)).encode()+b'\r\nConnection: close\r\n\r\n'+body)
  conn.close();listener.close();return data.decode()
 with concurrent.futures.ThreadPoolExecutor() as ex:
  f=ex.submit(gateway_host)
  cmd="socat TCP-LISTEN:8792,bind=127.0.0.1,reuseaddr VSOCK-CONNECT:2:8792 >/tmp/s3-relay.log 2>&1 & relay=$!; sleep 1; curl --max-time 10 -sS http://127.0.0.1:8792/v1/responses; wait $relay"
  reply=ssh(cmd);request=f.result(timeout=30)
 record('vsock-loopback-http',reply=reply,request=request,passed=json.loads(reply)=={'vsock':'gateway-ok'})
 # Listen in the guest; CONNECT on Firecracker's host UDS is the reverse channel.
 ssh("nohup socat VSOCK-LISTEN:8793,reuseaddr EXEC:/bin/cat >/tmp/s3-vsock-guest.log 2>&1 < /dev/null > /dev/null 2>&1 &")
 time.sleep(1)
 c=socket.socket(socket.AF_UNIX);c.settimeout(10);c.connect(uds);c.sendall(b'CONNECT 8793\n');ack=c.recv(128).decode();c.sendall(b'host-to-guest\n');reply=c.recv(128).decode();c.close()
 record('vsock-host-to-guest',ack=ack,reply=reply,passed=ack.startswith('OK ') and reply=='host-to-guest\n')
finally:
 if proc:
  try:ssh('poweroff')
  except Exception:pass
  try:proc.wait(timeout=20)
  except subprocess.TimeoutExpired:proc.kill();proc.wait()
 subprocess.run(['ip','link','del','hth1'],capture_output=True)
 (out/'vsock-results.json').write_text(json.dumps(results,indent=2)+'\n')
