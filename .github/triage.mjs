import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const queues = ['needs-info', 'needs-review'];
const headings = ['使用场景', '希望怎么做', '补充信息', '哪个部分出了问题', '问题与复现步骤', 'NDM 版本', 'Windows 版本', '浏览器与扩展版本', '诊断信息'];
const placeholder = /^(?:noresponse|na|none|null|无|暂无|没有|同上|如题|见标题|同标题|测试|test|不清楚|不知道|随便|123+|[a-z])$/u;
const normalize = s => s.normalize('NFKC').toLowerCase().replace(/[\p{P}\p{Z}\p{Cf}\s]/gu, '');

export function classify({title, body}) {
  const text = (body ?? '').replace(/<!--[\s\S]*?-->/g, '').trim();
  const fields = new Map();
  let key;
  for (const line of text.split(/\r?\n/)) {
    const name = line.trim().replace(/^###\s+/, '');
    if (line.trim().startsWith('### ') && headings.includes(name)) {
      key = name;
      fields.set(key, []);
    } else if (key) fields.get(key).push(line);
  }
  const value = k => normalize((fields.get(k) ?? []).join('\n'));
  const missing = s => !s || placeholder.test(s);
  const headline = normalize(title);
  const repeated = s => missing(s) || s === headline;
  let type, incomplete;
  if (fields.has('使用场景') || fields.has('希望怎么做')) {
    type = 'enhancement';
    const scenario = value('使用场景'), solution = value('希望怎么做');
    const extra = value('补充信息');
    const informativeExtra = !repeated(extra) && extra !== scenario && extra !== solution;
    // Some authors describe both the problem and the request in one field (#16).
    const combined = [scenario, solution].some(s => !repeated(s) && s.length >= 40 && /希望|建议|能否|能不能|可否|期望/.test(s));
    incomplete = !informativeExtra && !(combined && scenario !== solution) && (missing(scenario) || missing(solution) || scenario === solution);
  } else if (fields.has('问题与复现步骤') || fields.has('哪个部分出了问题')) {
    type = 'bug';
    incomplete = repeated(value('问题与复现步骤')) && repeated(value('诊断信息'));
  } else {
    incomplete = repeated(normalize(text));
  }
  return [incomplete ? queues[0] : queues[1], type].filter(Boolean);
}

export function changes(issue) {
  const labels = issue.labels.map(l => l.name);
  const [queue, type] = classify(issue);
  const add = labels.includes(queue) ? [] : [queue];
  if (type && !labels.some(l => ['question','bug','enhancement'].includes(l))) add.push(type);
  return { add, remove: queues.filter(l => l !== queue && labels.includes(l)) };
}

function run() {
  const api = (path, ...args) => execFileSync('gh', ['api', `repos/${process.env.GITHUB_REPOSITORY}/issues${path}`, ...args], {encoding:'utf8', maxBuffer: 16 * 1024 * 1024});
  const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
  if (process.env.GITHUB_EVENT_NAME === 'workflow_dispatch') {
    for (const issue of JSON.parse(api('?state=all&per_page=100'))) {
      if (!issue.pull_request) console.log(`#${issue.number}`, classify(issue));
    }
    return;
  }
  const path = `/${event.issue.number}`;
  const issue = JSON.parse(api(path));
  if (issue.state !== 'open' || issue.pull_request) return;
  const {add, remove} = changes(issue);
  if (add.length) api(`${path}/labels`, '-X', 'POST', ...add.flatMap(l => ['-F', `labels[]=${l}`]));
  for (const name of remove) api(`${path}/labels/${name}`, '-X', 'DELETE');
}
if (import.meta.url === pathToFileURL(process.argv[1]).href) run();
