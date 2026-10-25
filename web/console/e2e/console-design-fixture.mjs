// Built-console visual/interaction checks. All account, usage and redaction data is simulated.
import { chromium, expect } from '@playwright/test';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve, sep } from 'node:path';
import { me, thread, machine } from './harness-fixture-data.mjs';
const build=resolve(process.env.HEARTH_CONSOLE_DESIGN_DIST??'/private/tmp/hearth-monocode-console-dist');
const out=process.env.HEARTH_CONSOLE_DESIGN_OUT??'/private/tmp/hearth-monocode-ui';
const port=Number(process.env.HEARTH_CONSOLE_DESIGN_PORT??5202), origin=`http://127.0.0.1:${port}`;
const rust=await readFile(new URL('../../../crates/hearth-control/src/console.rs',import.meta.url),'utf8');
const policy=rust.split('pub const CSP: &str = "')[1]?.split('";')[0]?.replace(/\\\r?\n\s*/g,'');
if(!policy)throw new Error('Missing actual console policy');
const server=createServer(async(req,res)=>{
  try{
    let path=resolve(build,`.${decodeURIComponent(new URL(req.url,origin).pathname)}`);
    if(path!==build&&!path.startsWith(build+sep))return res.writeHead(404).end();
    if(!path.split('/').at(-1).includes('.'))path=resolve(build,'index.html');
    const content=await readFile(path),ext=path.split('.').at(-1);
    res.writeHead(200,{'content-type':{html:'text/html',js:'text/javascript',css:'text/css',svg:'image/svg+xml',woff2:'font/woff2',json:'application/json'}[ext]??'application/octet-stream','content-security-policy':policy}).end(content);
  }catch{res.writeHead(404).end()}
});
const now=1792886400;
const emptyUsage={scope:'me',team:null,since_unix:now-30*86400,as_of_unix:now,groups:[],calls:[],next_before:null,budgets:[],budgets_truncated:false,quota:null,team_budget:null,cost_basis:'Configured ledger pricing. Unpriced calls are unknown, not free. Not a provider invoice.'};
const groups=Array.from({length:12},(_,i)=>({day:`2026-10-${String(i+12).padStart(2,'0')}`,model:i%3?'claude-sonnet':'gpt-5.4',purpose:'turn',requests:[4,11,8,19,12,7,26,18,9,32,21,16][i],unsettled:i===11?1:0,usage_unknown:0,cost_unknown:0,input_tokens:3200+i*417,output_tokens:600+i*91,cache_read_tokens:1000,cache_write_tokens:0,known_cost_micros:12800+i*3175}));
const fullUsage={...emptyUsage,groups,budgets:[{thread:'th1',title:'Research synthesis',used:18400,limit:32000},{thread:'th2',title:'Repository review',used:6420,limit:12000}],calls:[{id:42,thread:'th1',model:'claude-sonnet',purpose:'turn',outcome:'succeeded',started_at_unix:now-150,input_tokens:3500,output_tokens:970,cache_read_tokens:1000,cache_write_tokens:0,cost_micros:28500}]};
const rules=[{id:'aws-access-token',source:'gitleaks',description:'AWS',unsupported:null,default:true},{id:'github-pat',source:'gitleaks',description:'GitHub',unsupported:null,default:true},{id:'generic-api-key',source:'gitleaks',description:'Generic',unsupported:null,default:false},{id:'file-only',source:'gitleaks',description:'File',unsupported:'matches file paths only',default:false}];
const profile={id:'p1',name:'Production token rules',status:'draft',revision:'a'.repeat(64),rules:['aws-access-token','github-pat'],created_at_unix:now-600,published_at_unix:null,retired_at_unix:null};
const run={id:'r1',profile_id:'p2',profile_name:'Default token rules',state:'running',pass:1,generation:1,counts:{tables:{thread_events:{scanned:148,skipped:0,redacted:7}},findings:{'github-pat':7},receipts:7,cut:0,memory_unmatched:0,memory_only:{},summaries_redigested:0,stale:0,deferred:0,refused:{},fenced:false},error:null,requested_by:null,created_at_unix:now-300,started_at_unix:now-290,finished_at_unix:null,finished_lsn:null,shards:{total:8,queued:1,running:1,completed:6,failed:0,cancelled:0},deferred:1};
const dev={...machine,name:'dev',team_id:'studio',image:'ubuntu',vcpus:4,mem_mib:8192,disk_gib:40,idle_stop_minutes:30,last_stop:'clean',guest_ip:'172.30.0.2',host_id:'h1',host_machine_name:'m1',guest_host_key:null,cloned_from:null};
const devUsage={machine:dev.id,name:'dev',sampled_at_unix:now,stale:false,running:true,cpu_percent:27,cpu_recent:[12,18,14,32,27],memory_bytes:3.2*2**30,memory_allocated_bytes:8*2**30,disk_bytes:8.7*2**30,disk_provisioned_bytes:40*2**30,host_build:'same'};
const tasks=['ready','claimed','blocked','done'].map((state,i)=>({id:i+1,machine_id:dev.id,machine:'dev',title:['Build the research index','Review source citations','Publish the report','Connect data sources'][i],detail:'',parent:null,status:state==='done'?'done':'open',state,ready:state==='ready',claimed_by:state==='claimed'?'th1':null,claim_stale:false,open_blockers:state==='blocked'?[2]:[],unblocks:0,note:null,created_at_unix:now-600,closed_at_unix:state==='done'?now-60:null}));
const extraScenes={'overview-empty':['/','Overview'],'machines-setup':['/machines','Machines'],'teammates-setup':['/teammates','Teammates'],'teams-empty':['/teams','Teams'],'overview-populated':['/','Overview'],'machines-populated':['/machines/studio','Machines'],'tasks-populated':['/tasks/studio','Tasks'],'teams-populated':['/teams','Teams']};
let browser;const results=[];
try{
  server.listen(port,'127.0.0.1');await once(server,'listening');
  browser=await chromium.launch({executablePath:process.env.HEARTH_CHROME_PATH??'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',headless:true});await mkdir(out,{recursive:true});
  for(const [variant,width,height,colorScheme] of [['desktop-dark',1440,1050,'dark'],['phone-dark',390,844,'dark'],['desktop-light',1440,1050,'light'],['phone-light',390,844,'light']]){
    for(const scene of ['usage-empty','usage-populated','usage-error','redaction-empty','redaction-populated',...Object.keys(extraScenes)]){
      const context=await browser.newContext({viewport:{width,height},colorScheme}),page=await context.newPage(),errors=[],writes=[];
      page.on('pageerror',e=>errors.push(e.message));
      const isRedaction=scene.startsWith('redaction'),isEmpty=scene.endsWith('empty'),extra=extraScenes[scene],hasTeam=!!extra&&scene.endsWith('populated');
      let selectedOverview={revision:'a'.repeat(64),rules,profiles:isEmpty?[]:[profile],runs:isEmpty?[]:[run]};
      await page.route('**/api/v1/**',async route=>{
        const request=route.request(),url=new URL(request.url()),path=url.pathname;
        if(request.method()!=='GET'){
          writes.push({path,method:request.method(),body:request.postDataJSON()});
          if(path==='/api/v1/redaction/profiles'){selectedOverview={...selectedOverview,profiles:[profile]};return route.fulfill({status:201,contentType:'application/json',body:JSON.stringify(profile)})}
          return route.fulfill({status:403,contentType:'application/json',body:'{"error":"Unexpected fixture write"}'});
        }
        if(path==='/api/v1/usage'&&scene==='usage-error')return route.fulfill({status:503,contentType:'application/json',body:'{"error":"Fixture usage unavailable"}'});
        const body=path==='/api/v1/me'?{...me,user:{...me.user,instance_admin:true},teams:hasTeam?[{slug:'studio',name:'Product studio',role:'owner'}]:[]}:path==='/api/v1/me/notifications'?{unread:0,items:[]}:path==='/api/v1/csrf'?{csrf:'design-fixture'}:path==='/api/v1/usage'?(isEmpty?emptyUsage:fullUsage):path==='/api/v1/redaction'?selectedOverview:path==='/api/v1/models'?{models:['chat'],default:'chat'}:path==='/api/v1/teams/studio/machines'?[dev]:path==='/api/v1/teams/studio/usage'?[devUsage]:path==='/api/v1/teams/studio/threads'?[{...thread,team:'studio',machine_id:dev.id}]:path==='/api/v1/teams/studio/tasks'?{tasks,truncated:false}:path==='/api/v1/teams/studio/audit'?{rows:[],next_before:null}:[];
        return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
      });
      try{
        await page.goto(extra?`${origin}${extra[0]}`:`${origin}/${isRedaction?'redaction':'usage'}`);
        await expect(page.getByRole('heading',{name:extra?extra[1]:isRedaction?'Redaction':'Usage',exact:true})).toBeVisible();
        if(extra){
          if(scene==='machines-setup')await expect(page.getByRole('table',{name:'Machines',exact:true})).toBeVisible();
          if(scene==='teammates-setup')await expect(page.getByRole('table',{name:'Teammates',exact:true})).toBeVisible();
          if(scene==='machines-populated')await expect(page.getByRole('list',{name:'Machines',exact:true})).toBeVisible();
          if(scene==='tasks-populated'){
            await expect(page.getByRole('button',{name:'#1 Build the research index',exact:true})).toBeVisible();
            await page.getByRole('tab',{name:'List',exact:true}).click();await expect(page.getByRole('tab',{name:'List',exact:true})).toHaveAttribute('aria-selected','true');
          }
          if(width>767||scene==='machines-setup'){
            if(width<768)await page.getByRole('button',{name:'Menu',exact:true}).click();
            const nav=page.getByRole('navigation',{name:'Workspace',exact:true});
            for(const name of ['Machines','Tasks','Teammates','Notes','Skills','Teams','Papercuts'])await expect(nav.getByRole('link',{name,exact:true})).toBeVisible();
            if(width<768)await page.keyboard.press('Escape');
          }
        }else if(isRedaction){
          await expect(page.getByRole('heading',{name:isEmpty?'Ready for your first scan':'1 run in progress',exact:true})).toBeVisible();
          await page.getByText('Scope and limitations',{exact:true}).click();await expect(page.getByRole('heading',{name:'Not reached',exact:true})).toBeVisible();
          await page.getByText('Scope and limitations',{exact:true}).click();
        }else if(scene==='usage-error'){
          await expect(page.getByRole('alert')).toBeVisible();await expect(page.getByRole('group',{name:'Usage summary'})).toHaveCount(0);
        }else{
          await expect(page.getByRole('group',{name:'Usage summary'})).toBeVisible();
          if(isEmpty){await expect(page.getByRole('heading',{name:'No activity in this period'})).toBeVisible();await expect(page.getByRole('img',{name:/Recorded requests/})).toHaveCount(0)}
          else await expect(page.getByRole('img',{name:/Recorded requests/})).toBeVisible();
        }
        const overflow=await page.evaluate(()=>document.documentElement.scrollWidth-innerWidth);expect(overflow).toBeLessThanOrEqual(1);
        await page.evaluate(()=>window.scrollTo(0,0));
        await page.screenshot({path:`${out}/${variant}-${scene}.png`,fullPage:true});
        if(scene==='teams-empty'){
          await page.getByRole('button',{name:'Create team',exact:true}).click();
          const dialog=page.getByRole('dialog',{name:'Create a team',exact:true});await expect(dialog).toBeVisible();
          await dialog.getByRole('textbox',{name:'Team name',exact:true}).fill('Research studio');
          await dialog.getByRole('textbox',{name:'Team URL',exact:true}).fill('research-studio');
          await expect(dialog.getByRole('button',{name:'Create team',exact:true})).toBeEnabled();
          await page.screenshot({path:`${out}/${variant}-team-form.png`,fullPage:true});
          await dialog.getByRole('button',{name:'Cancel',exact:true}).click();expect(writes).toEqual([]);
        }
        if(isRedaction&&isEmpty){
          await page.getByRole('button',{name:'Create the default profile',exact:true}).click();
          await expect(page.getByRole('button',{name:'Publish',exact:true})).toBeVisible();
          await page.getByRole('button',{name:'Publish',exact:true}).click();await expect(page.getByRole('dialog',{name:'Publish and run?'})).toBeVisible();
          expect(writes.map(w=>w.path)).toEqual(['/api/v1/redaction/profiles']);
          await page.getByRole('button',{name:'Back',exact:true}).click();
          await page.getByRole('button',{name:'Choose rules…',exact:true}).click();await expect(page.getByRole('group',{name:'Rules'})).toBeVisible();
          await expect(page.getByRole('checkbox',{name:'file-only'})).toHaveCount(0);
          expect(await page.evaluate(()=>document.documentElement.scrollWidth-innerWidth)).toBeLessThanOrEqual(1);
          await page.evaluate(()=>window.scrollTo(0,0));
        await page.screenshot({path:`${out}/${variant}-redaction-rules.png`,fullPage:true});
        }
        expect(errors).toEqual([]);results.push({variant,scene,overflow,writes});
      }finally{await context.close()}
    }
  }
  await writeFile(`${out}/results.json`,JSON.stringify({scope:'Built console with account/data/API fixtures. No live redaction, account or financial action.',results},null,2));
  console.log(`PASS ${results.length} console desktop/phone light/dark states, disclosure and profile confirmation checks`);
}finally{await browser?.close();server.closeAllConnections();await new Promise(resolve=>server.close(resolve))}
