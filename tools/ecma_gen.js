// node tools/ecma_gen.js SEED COUNT : random expressions of the supported subset, with what JavaScript
// makes of them. Used by tests/ecma.rs
let a0=+process.argv[2]|0;const N=+process.argv[3];
const R=()=>{a0=a0+0x6D2B79F5|0;let t=Math.imul(a0^a0>>>15,1|a0);t=t+Math.imul(t^t>>>7,61|t)^t;return((t^t>>>14)>>>0)/4294967296};
const pick=a=>a[Math.floor(R()*a.length)],go=(a,...x)=>pick(a)(...x);
const CMP=['<','<=','>','>=','==','!=','===','!=='];
const num=d=>d<=0?pick(['n','0','1','2.5','-1','10','1e3','0.1','7','0x10','1e21','1e-7','123456789012','a.length','s.length','o.k','a[0]','a[1]']):go([
 ()=>`(${num(d-1)} ${pick(['+','-','*','/','%'])} ${num(d-1)})`,()=>`Math.${pick(['abs','floor','ceil','round','trunc'])}(${num(d-1)})`,
 ()=>`Math.${pick(['min','max'])}(${num(d-1)}, ${num(d-1)})`,()=>`${str(d-1)}.indexOf(${str(d-1)})`,()=>`${arr(d-1)}.indexOf(${num(d-1)})`,
 ()=>`(-${pick(['n','1','2.5','a[0]'])})`,()=>`(${bool(d-1)} ? ${num(d-1)} : ${num(d-1)})`,()=>`Number(${go([str,num,bool],d-1)})`,
 ()=>`parseInt(${go([str,num],d-1)})`,()=>`parseFloat(${str(d-1)})`,()=>`(${str(0)} * ${num(0)})`,()=>`(${arr(0)} - ${num(0)})`,()=>`(${bool(d-1)} + ${num(d-1)})`,()=>num(0)]);
const str=d=>d<=0?pick(['s',"'a'","''","'b c'","'10'","'3.5'","'12px'","' 4 '","'0x1F'","'a,b'","'é'","'1e2'","'-7'","'.5'","'Infinity'","'1_0'","'+3'","'1.2.3'"]):go([
 ()=>`(${str(d-1)} + ${go([num,str,bool,arr],d-1)})`,()=>`${str(d-1)}.slice(${pick(['','1','-1','0, 2','-2, -1','1.5'])})`,
 ()=>`${str(d-1)}.substring(${pick(['1','2, 0','-1, 2','0, 99'])})`,()=>`${str(d-1)}.${pick(['toUpperCase','toLowerCase','trim'])}()`,
 ()=>`${str(d-1)}.charAt(${num(0)})`,()=>`String(${go([num,bool,arr],d-1)})`,()=>`${arr(d-1)}.join(${pick(["'-'","","''"])})`,
 ()=>`typeof ${pick(['n','s','a','o','u','zz','true'])}`,()=>`(${bool(d-1)} ? ${str(d-1)} : ${str(d-1)})`,()=>str(0)]);
const bool=d=>d<=0?pick(['true','false']):go([()=>`(${num(d-1)} ${pick(CMP)} ${num(d-1)})`,()=>`(${str(d-1)} ${pick(CMP)} ${str(d-1)})`,
 ()=>`(${go([num,bool],d-1)} ${pick(CMP)} ${str(d-1)})`,()=>`!${go([num,str,bool,arr],d-1)}`,()=>`(${bool(d-1)} ${pick(['&&','||'])} ${bool(d-1)})`,
 ()=>`Boolean(${go([num,str],d-1)})`,()=>`${str(d-1)}.${pick(['includes','startsWith','endsWith'])}(${str(d-1)})`,()=>`${arr(d-1)}.includes(${num(d-1)})`,
 ()=>`('k' in o)`,()=>`(${arr(d-1)} ${pick(['==','!=','===','<','>='])} ${go([str,num,bool],d-1)})`,()=>`(${num(0)} in a)`,()=>`(u ${pick(CMP)} ${num(0)})`]);
const arr=d=>d<=0?pick(['a','[]','[1]',"['a', 2]",'[true, 0]']):go([()=>`${arr(d-1)}.concat(${go([arr,num,str],d-1)})`,()=>`${arr(d-1)}.slice(${pick(['','1','-1','0, 2'])})`,
 ()=>`[${num(d-1)}, ${str(d-1)}]`,()=>`${str(0)}.split(${pick(["','","''","' '",""])})`,()=>arr(0)]);
const enc=v=>v===undefined||v===null?'undefined':typeof v==='boolean'?['b',v]:typeof v==='number'?['n',v!==v?'NaN':v===Infinity?'inf':v===-Infinity?'-inf':v===0?0:v]:typeof v==='string'?['s',v]:['a',v.map(enc)];
const seen=new Set(),out=[];
while(out.length<N){const e=go([num,str,bool,arr],1+Math.floor(R()*3));if(seen.has(e))continue;seen.add(e);
 let c;try{c={src:e,ok:true,val:enc(new Function('n','s','a','o','u','return ('+e+')')(3,'abc',[1,2,3],{k:1},undefined))}}catch(x){c={src:e,ok:false}}
 out.push(JSON.stringify(c))}
process.stdout.write(out.join('\n')+'\n');
