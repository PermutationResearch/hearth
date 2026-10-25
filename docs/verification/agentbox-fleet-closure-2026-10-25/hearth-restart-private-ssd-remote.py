from pathlib import Path
import json,os,subprocess,time,urllib.request

root=Path('/var/lib/hearth-abx01a16')
mount=json.loads(subprocess.check_output(['findmnt','-J',str(root/'docker-data')],text=True))['filesystems'][0]
assert mount['source']=='/dev/nbd0'
assert (root/'run/storage-ssd-01a16.json').is_file()
assert Path('/sys/class/net/habx1a16').exists()
assert (root/'run/bridge-owned').read_text().strip()=='01a16eaa'
unit=Path('/run/systemd/system/hearth-abx01a16.slice')
assert not unit.exists()
unit.write_text('[Unit]\nDescription=Private Hearth AgentBox qualification workers\n[Slice]\nCPUQuota=200%\nMemoryMax=768M\nTasksMax=1024\n')
subprocess.run(['systemctl','daemon-reload'],check=True)
subprocess.run(['systemctl','start','hearth-abx01a16.slice'],check=True)
path=str(root/'bin')+':'+str(root/'tooling/docker')+':/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin'
subprocess.run(['systemd-run','--quiet','--collect','--unit=hearth-abx-closure-docker','--property=Delegate=yes','--property=MemoryMax=768M','--property=CPUQuota=200%','--setenv=PATH='+path,'--',str(root/'tooling/docker/dockerd'),'--config-file='+str(root/'daemon.json')],check=True)
docker=[str(root/'tooling/docker/docker'),'--host=unix://'+str(root/'run/docker.sock')]
deadline=time.monotonic()+120
while subprocess.run(docker+['info','--format','{{.ID}}'],capture_output=True).returncode:
    assert time.monotonic()<deadline,'private Docker readiness deadline'
    time.sleep(1)
assert not subprocess.check_output(docker+['ps','-q'],text=True).strip()
print('same dedicated Docker configuration ready on verified SSD disk; all retained containers stopped',flush=True)
package=root/'tooling/node_modules/@madarco/agentbox'
environment={
 'HOME':str(root/'operator'),'PATH':path,'NODE_ENV':'production',
 'AGENTBOX_HUB_HOST':'127.0.0.1','AGENTBOX_HUB_PORT':'17887',
 'AGENTBOX_CLI_ENTRY':str(package/'dist/index.js'),'AGENTBOX_CLI_VERSION':'0.33.0',
 'AGENTBOX_RUNTIME_ROOT':str(package/'runtime'),
 'DOCKER_HOST':'unix://'+str(root/'run/docker.sock'),
 'AGENTBOX_DOCKER_CONTEXT':str(root/'context'),
}
args=['systemd-run','--quiet','--collect','--unit=hearth-abx-closure-hub','--property=User=habx01a16','--property=MemoryMax=512M','--property=CPUQuota=100%']
args+=['--setenv='+k+'='+v for k,v in environment.items()]
subprocess.run(args+['--',str(root/'tooling/node-v22.23.4-linux-arm64/bin/node'),str(package/'runtime/hub/apps/hub/server.js')],check=True)
token=(root/'operator/.agentbox/hub/token').read_text().strip()
deadline=time.monotonic()+180
while True:
    try:
        response=urllib.request.urlopen(urllib.request.Request('http://127.0.0.1:17887/api/v1/system',headers={'Authorization':'Bearer '+token}),timeout=5)
        data=json.load(response)
        break
    except OSError:
        assert time.monotonic()<deadline,'private Hub readiness deadline'
        time.sleep(1)
assert data['build']['version']=='0.33.0',data.get('build')
p=root/'run/ssd-service-profile.json'
p.write_text(json.dumps(dict(docker_slice=dict(cpu_percent=200,memory_mib=768,tasks=1024),docker_service=dict(cpu_percent=200,memory_mib=768),hub_service=dict(cpu_percent=100,memory_mib=512),hub_build=data['build'],mount=mount,configuration='original dedicated daemon.json and per-worker limits retained'),indent=2)+'\n')
p.chmod(0o600)
print('pinned private AgentBox Hub ready on loopback',flush=True)
