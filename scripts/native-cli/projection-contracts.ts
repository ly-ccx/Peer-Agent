// Development oracle only. The product has no JS runtime dependency.
import assert from 'node:assert/strict';
import {readFileSync,writeFileSync} from 'node:fs';
import {createRuntimeProjection} from '../../packages/runtime-core/src/projection.ts';

const file=new URL('../../packages/protocol/contracts/native-cli/runtime-projection.json',import.meta.url);
const data=JSON.parse(readFileSync(file,'utf8'));
// Native provider projection tests consume every mode and localMembership vector.
let checks=0;
for(const c of data.cases) {
 const observed=[];
 for(const mode of data.modes) {
  const tool={name:'fixture',capabilityId:'local.fixture',description:'Synthetic manifest',inputSchema:{type:'object'},...c.manifest};
  try {
   const projection=createRuntimeProjection([tool],{mode,createdAt:'2026-11-18T00:00:00.000Z'});
   observed.push({mode,available:projection.tools.length===1});
  } catch(error) {
   assert.equal((error as {code:string}).code,'invalid_tool_definition');
   observed.push({mode,error:'manifest_invalid'});
  }
  checks++;
 }
 if(process.argv.includes('--write')) c.expected=observed;
 else assert.deepEqual(observed,c.expected,c.name);
}
if(process.argv.includes('--write'))writeFileSync(file,JSON.stringify(data,null,2)+'\n');
console.log(JSON.stringify({ok:true,cases:data.cases.length,checks,scope:'Actual shared TS projection validates and filters the same synthetic manifests for every existing runtime mode. No execution or permission granted.'}));
