// The results that tests/ecma.rs compares with. Run: node tools/ecma_builtins.js > tests/fixtures/ecma_builtins.jsonl
const n=3,s='abc',a=[1,2,3],o={k:1},u=null;
const X=`Boolean(0)|Boolean('')|Boolean('0')|Boolean([])|Boolean()|Number()|Number('12')|Number(true)|Number('')|String()|String(12)|String([1,[2,3]])|String(true)
Math.abs(-2.5)|Math.abs('-3')|Math.floor(-1.5)|Math.floor(1.7)|Math.ceil(1.2)|Math.ceil(-1.7)|Math.round(2.5)|Math.round(-2.5)|Math.round(1.4)|Math.round(0.49999999999999994)|Math.round(4503599627370497)|Math.trunc(-1.7)|Math.trunc(2.9)|Math.sqrt(16)|Math.pow(2, 10)|Math.pow(2, -1)|Math.min(3, 1, 2)|Math.max(3, 1, 2)|Math.min('2', 5)|Math.max(-1, -2)
JSON.stringify(a)|JSON.stringify(o)|JSON.stringify('x"y')|JSON.stringify(null)|JSON.stringify(true)|JSON.stringify(100.5 + 0.5)|JSON.stringify([0.5, 1e21, 1e-7])|JSON.stringify('é\\n')
Array.isArray(a)|Array.isArray(o)|Array.isArray('x')|Object.keys(o)|Object.keys({})
n.toString()|true.toString()|o.toString()|a.toString()|s.toString()|(1.5).toString()
'aBc'.toUpperCase()|'aBc'.toLowerCase()|'  a b '.trim()|'\\t\\na'.trim()|'\\ufeffa'.trim()
s.includes('b')|s.includes('x')|s.includes('')|s.includes('a', 1)|s.startsWith('ab')|s.startsWith('b')|s.startsWith('b', 1)|s.endsWith('bc')|s.endsWith('ab')|s.endsWith('ab', 2)
'abcabc'.indexOf('c')|'abcabc'.indexOf('c', 3)|'abc'.indexOf('')|'abc'.indexOf('x')|'abc'.indexOf('', 2)|'abc'.indexOf('a', -5)
s.concat('d', 1)|s.concat()|s.concat([1, 2])
s.charAt(1)|s.charAt()|s.charAt(5)|s[1]|s[5] == null|s[3] == null|s.length|a.length
s.slice(1)|s.slice(-2)|s.slice(0, -1)|s.slice(2, 1)|s.slice()|s.slice(-9)|s.slice(1, 99)|s.substring(1)|s.substring(2, 0)|s.substring(-1, 2)|s.substring(1, 99)|s.substring()
'a,b,c'.split(',')|s.split('')|s.split()|s.split('x')|'a,b,c'.split(',', 2)|''.split(',')|''.split('')|'a,b'.split(',', 0)
a.concat(4)|a.concat([4, 5])|a.concat([4], 5, [[6]])|a.concat()
a.slice(1)|a.slice(-1)|a.slice(0, -1)|a.slice(2, 1)|a.slice()|a.indexOf(2)|a.indexOf(9)|a.indexOf('2')|a.indexOf(1, 1)|[1, 2, 1].indexOf(1, -1)|a.includes(3)|a.includes('3')|a.includes(1, 1)|a.join()|a.join('-')|a.join('')|[null, 1].join()|[].join()|[[1, 2], 3].join(';')
[1, 2].toString()|[null].toString()
'😀x'.length|'😀x'.indexOf('x')|'😀x'.charAt(2)|'😀x'.slice(2)|'😀x'.substring(2)|'é'.toUpperCase()|'ß'.toUpperCase()|'😀x'[2]
a.slice('1')|a.slice(1.9)|s.slice(1.9)|s.slice('1')|a.slice(null)|s.substring('1', '2')|s.substring(1.9)
'ab'.split('b')|s.slice(undefined, 2)|s.substring(undefined, 2)|s.includes()|'undefined'.includes()|[undefined].includes()`.split(/[|\n]/);
for(const e of X){let v;try{v=eval(e)}catch(x){v='THROWS '+x.message}; console.log(JSON.stringify([e, v === undefined ? null : v]));}
