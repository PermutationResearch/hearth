import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { ResearchEvidence } from '../src/components/ResearchEvidence';
import { fold, type Item } from '../src/threads';

const output = JSON.stringify({saved:true,reproduced:true,envelope:{citations:[{role:'source',source_url:'javascript:alert(1)',freshness:'unknown'}]},evidence:[{type:'ui_spec',spec:{elements:{root:{props:{title:'BTC comparison',assumptions:'not fills',grid:{columns:[{key:'value',label:'Value'}],records:[{value:'123.45'}]}}}}}},{type:'book',data:{symbol:'BTC',bids:[[1,2]],asks:[[3,4]],note:'not fills'}},{type:'market',data:{events:[{title:'BTC',markets:[{question:'Above?',outcomes:[{label:'Yes',price:0.45}]}]}],note:'indicative'}}]});
describe('research evidence', () => {
 it('renders reproduced cards inline and refuses unsafe source links', () => {
  const html=renderToStaticMarkup(<ResearchEvidence output={output}/>);
  expect(html).toContain('BTC comparison');expect(html).toContain('123.45');expect(html).toContain('Backpack order book');expect(html).toContain('45%');expect(html).toContain('provider freshness unknown');expect(html).not.toContain('href="javascript:');
 });
 it('does not render unverified evidence',()=>{
  const value=JSON.parse(output);value.reproduced=false;const html=renderToStaticMarkup(<ResearchEvidence output={JSON.stringify(value)}/>);expect(html).toContain('could not be reproduced');expect(html).not.toContain('123.45');
 });
 it('keeps the research result visible in the conversation',()=>{
  const call: Item={kind:'call',seq:1,id:'x',tool:'compare_venue_prices',args:{},status:'done',output};expect(fold([call])[0]).toEqual(call);
 });
});
