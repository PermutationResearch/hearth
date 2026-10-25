// Wallet product states against a real build. Account, RPC and Hearth APIs are fixtures.
import { chromium, expect } from '@playwright/test';
import { mkdir, writeFile } from 'node:fs/promises';
import { thread, machine, me, events } from './harness-fixture-data.mjs';
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5199';
const out = process.env.HEARTH_UI_SMOKE_OUT ?? '/private/tmp/hearth-wallet-product-ui';
const address = '0x1111111111111111111111111111111111111111';
const scenes = [
  ['desktop-dark-base-zero',1440,1000,'dark',8453,'0x0'],
  ['desktop-light-tempo-balance',1440,1000,'light',4217,'0x10707dc'],
  ['phone-dark-base-zero',390,844,'dark',8453,'0x0'],
  ['phone-light-tempo-balance',390,844,'light',4217,'0x10707dc'],
  ['desktop-dark-error',1440,1000,'dark',8453,'error'],
  ['phone-light-error',390,844,'light',4217,'error'],
  ['desktop-dark-loading',1440,1000,'dark',8453,'loading'],
  ['phone-light-testnet',390,844,'light',84532,'unsupported'],
  ['desktop-light-unsupported',1440,1000,'light',1,'unsupported'],
];
const browser = await chromium.launch({executablePath:process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',headless:true});
const results=[];
await mkdir(out,{recursive:true});
try {
  for(const [name,width,height,colorScheme,chainId,value] of scenes){
    const context=await browser.newContext({viewport:{width,height},colorScheme});
    const page=await context.newPage();
    const methods=[],errors=[];let release;
    const gate=new Promise(resolve=>{release=resolve});
    page.on('pageerror',error=>errors.push(error.message));
    await page.exposeFunction('walletVisualRead',async({method})=>{
      methods.push(method);
      if(method==='eth_chainId')return `0x${chainId.toString(16)}`;
      if(method==='eth_call'){
        if(value==='error')throw new Error('Fixture RPC unavailable');
        if(value==='loading')await gate;
        return value==='loading'?'0x0':value;
      }
      throw new Error('A visual fixture cannot sign, connect or transact');
    });
    await page.addInitScript(()=>{
      window.ethereum={request:input=>window.walletVisualRead(input)};
      Object.defineProperty(navigator,'clipboard',{value:{writeText:async text=>{window.copiedWallet=text}}});
    });
    await page.route('**/api/v1/**',async route=>{
      const path=new URL(route.request().url()).pathname;
      if(path.endsWith('/events'))return route.fulfill({contentType:'text/event-stream',body:events.map(event=>`event: event\ndata: ${JSON.stringify(event)}\n\n`).join('')});
      const data={
        '/api/v1/me':me,'/api/v1/csrf':{csrf:'wallet-ui-fixture'},'/api/v1/me/notifications':{unread:0,items:[]},
        '/api/v1/ui-profiles':{profiles:[]},'/api/v1/me/ui-preferences':{profile_id:'hearth',revision:null},
        '/api/v1/wallets':{available:true,wallets:[{id:'w1',address,chain_id:chainId}]},'/api/v1/payment-services':{available:false,services:[]},
        '/api/v1/threads/th1/purchases':{purchases:[]},'/api/v1/models':{models:['chat'],default:'chat'},
        '/api/v1/teams/acme/threads':[thread],'/api/v1/threads/th1':thread,'/api/v1/teams/acme/machines/dev':machine,
        '/api/v1/teams/acme/machines/dev/providers':[{id:'builtin',display_name:'Built-in',availability:{state:'available'}}],
      };
      return route.fulfill({contentType:'application/json',body:JSON.stringify(data[path]??[])});
    });
    // A fixture must never fall through to a public balance endpoint.
    await page.route(/^https:\/\/(mainnet\.base\.org|rpc\.tempo\.xyz)/,route=>route.abort('blockedbyclient'));
    try {
      await page.goto(`${base}/chat/th1`);
      await page.getByRole('button',{name:'Wallet',exact:true}).click();
      const panel=page.getByRole('region',{name:'Wallet & payments',exact:true});
      await expect(panel).toBeVisible();
      await expect(page.getByRole('button',{name:'Manage wallet',exact:true})).toBeVisible();
      if(value==='error'){
        await expect(page.getByText('Balance unavailable',{exact:true})).toBeVisible();
        await expect(page.getByRole('button',{name:'Retry balance'})).toBeVisible();
        await expect(page.getByText('0.00',{exact:true})).toHaveCount(0);
      }else if(value==='loading')await expect(page.getByRole('status',{name:'Loading wallet balance'})).toBeVisible();
      else if(value==='unsupported')await expect(page.getByText(chainId===84532?'Test network':'Unsupported network',{exact:true})).toBeVisible();
      else await expect(page.getByText(value==='0x0'?'0.00':'17.23798',{exact:true})).toBeVisible();
      const box=await panel.boundingBox();
      expect(box.x).toBeGreaterThanOrEqual(0);expect(box.x+box.width).toBeLessThanOrEqual(width);
      expect(await panel.evaluate(element=>element.scrollWidth-element.clientWidth)).toBeLessThanOrEqual(1);
      await page.screenshot({path:`${out}/${name}-full.png`,fullPage:true});
      await panel.screenshot({path:`${out}/${name}.png`});
      if(value==='0x0'){
        await page.getByRole('button',{name:'Copy wallet address',exact:true}).click();
        await expect(page.getByRole('button',{name:'Address copied',exact:true})).toBeVisible();
        expect(await page.evaluate(()=>window.copiedWallet)).toBe(address);
        await page.getByRole('button',{name:'Manage wallet',exact:true}).click();
        await expect(page.getByRole('button',{name:'Back to wallet',exact:true})).toBeVisible();
        await expect(page.getByRole('button',{name:/Unlink wallet on/})).toBeVisible();
        await panel.screenshot({path:`${out}/${name}-settings.png`});
        await page.getByRole('button',{name:'Back to wallet',exact:true}).click();
        await expect(page.getByText('0.00',{exact:true})).toBeVisible();
      }
      expect(methods.every(method=>['eth_chainId','eth_call'].includes(method))).toBe(true);
      expect(errors).toEqual([]);
      results.push({name,chainId,state:value,readonlyMethods:methods});
    }finally{release();await gate;await context.close()}
  }
  await writeFile(`${out}/results.json`,JSON.stringify({scope:'Built wallet UI with deterministic account/RPC/API fixtures; no live funds or authentication',results},null,2));
  console.log(`PASS ${results.length} wallet overview/error/loading/settings scenarios; no financial wallet methods`);
}finally{await browser.close()}
