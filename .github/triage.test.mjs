import test from 'node:test';
import assert from 'node:assert/strict';
import { classify, changes } from './triage.mjs';
const feature = (a,b,c='_No response_') => ({title:'RPC 密钥为啥强制填写？',body:`### 使用场景\r\n${a}\r\n### 希望怎么做\n${b}\n### 补充信息\n${c}`});
test('repeated form answers and placeholders', () => {
  for (const issue of [feature('自动更新软件最新版本','自动更新软件最新版本'),feature('RPC密钥为啥强制填写','RPC 密钥为啥强制填写！'),feature('同上','如题'),{title:'更新',body:null}]) assert.equal(classify(issue)[0],'needs-info');
});
test('allow short but distinct answers, screenshots and detailed reports', () => {
  for (const issue of [feature('脚本没有密钥栏','支持本地免密'),feature('同上','同上','![图](https://example.com/a.png)'),{title:'卡顿',body:'### 问题与复现步骤\n### 现象\n拖动时卡顿，关闭材质后正常'}]) assert.equal(classify(issue)[0],'needs-review');
});
test('accept a detailed combined report without a separate solution field', () => {
  const body = '### 使用场景\n复制下载链接后提示框不会自动弹到前台，需要手动打开软件一次。希望增加一个开关控制是否自动弹到前台。';
  assert.equal(classify({title:'改进建议',body})[0], 'needs-review');
});
test('preserve manual labels and reclassify after edits', () => {
  const issue = {...feature('本机调试','允许留空'), labels:[{name:'needs-info'},{name:'question'}]};
  assert.deepEqual(changes(issue),{add:['needs-review'],remove:['needs-info']});
  issue.labels[0].name='needs-review';
  assert.deepEqual(changes(issue),{add:[],remove:[]});
});
