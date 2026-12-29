// Run with the installed CLI and a local fake Messages server only:
// node tests/claude-search-offline.mjs target/debug/collab
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const version = spawnSync('claude', ['--version'], {encoding:'utf8'});
if (version.error?.code === 'ENOENT') {
  console.log('SKIP claude-search-offline: Claude Code is not installed.');
  process.exit(0);
}
assert.equal(version.status, 0);
console.log(version.stdout.trim());

const collab = resolve(process.argv[2] ?? 'target/debug/collab');
const quote = arg => `'${arg.replaceAll("'", "'\\''")}'`;

async function run({oldList = false, denyGrep = false} = {}) {
  const home = mkdtempSync(`${tmpdir()}/collab-search-`);
  const tree = `${home}/tree`, data = `${home}/data`;
  mkdirSync(tree);
  mkdirSync(data);
  writeFileSync(`${tree}/kite.txt`, 'fiber fixture\n');
  const results = new Map(), turns = new Map(), calls = new Map();
  let failure, serial = 0;
  const tool = (name, input, key = name) => {
    const id = `toolu_${++serial}`;
    calls.set(id,key);
    return {type:'tool_use', id, name, input};
  };
  const text = text => ({type:'text', text});
  const report = 'kite.txt:1 fiber fixture';
  const server = http.createServer(async (request, response) => {
    try {
      let body = '';
      for await (const part of request) body += part;
      if (request.url.split('?')[0] !== '/v1/messages') {
        response.writeHead(200, {'content-type':'application/json'});
        response.end('{"input_tokens":100,"data":[]}');
        return;
      }
      const {model, messages, tools} = JSON.parse(body);
      const child = model.includes('haiku');
      const turn = (turns.get(child) ?? 0) + 1;
      turns.set(child, turn);
      for (const item of messages.flatMap(m => m.content).filter(item => item.type === 'tool_result')) {
        results.set(calls.get(item.tool_use_id), item);
      }
      const grep = {pattern:'fiber', path:tree, output_mode:'content', '-n':true};
      let content;
      if (child && turn === 1) content = [tool('Grep',grep), tool('Glob',{pattern:'*.txt',path:tree})];
      else if (child && turn === 2) content = [tool('Read',{file_path:`${tree}/kite.txt`})];
      else if (child && turn === 3 && tools.some(t => t.name === 'SubagentHandback')) content = [tool('SubagentHandback',{message:report})];
      else if (child) content = [text(report)];
      else if (turn === 1) content = [tool('Agent',{
        description:'Search fixture', prompt:'Find fiber in the fixture.', subagent_type:'collab-search', run_in_background:false,
      })];
      else if (turn === 2 && !oldList && !denyGrep) content = [tool('Grep',grep,'main Grep')];
      else content = [text('Done.')];
      response.writeHead(200, {'content-type':'text/event-stream'});
      const emit = (type, fields) => response.write(`event: ${type}\ndata: ${JSON.stringify({type, ...fields})}\n\n`);
      emit('message_start', {message:{id:`msg_${serial}_${turn}`,type:'message',role:'assistant',model,content:[],usage:{input_tokens:10,output_tokens:1}}});
      content.forEach(({input, ...block}, index) => {
        emit('content_block_start', {index,content_block:input ? {...block,input:{}} : {...block,text:''}});
        emit('content_block_delta', {index,delta:input ? {type:'input_json_delta',partial_json:JSON.stringify(input)} : {type:'text_delta',text:block.text}});
        emit('content_block_stop', {index});
      });
      emit('message_delta', {delta:{stop_reason:content[0].type === 'tool_use' ? 'tool_use' : 'end_turn'},usage:{output_tokens:5}});
      emit('message_stop', {});
      response.end();
    } catch (error) {
      failure = error;
      response.destroy();
    }
  });
  try {
    await new Promise(ok => server.listen(0, '127.0.0.1', ok));
    const hook = [collab, 'hook', data, 'ann', '--search-worktree', tree];
    const settings = {hooks:{PreToolUse:[{matcher:'*',hooks:[{type:'command',command:hook.map(quote).join(' '),onFailure:'block'}]}]}};
    if (denyGrep) settings.permissions = {deny:['Grep']};
    const agents = {'collab-search':{
      description:'Search many files in the worktree.',
      prompt:'Use Read, Grep, and Glob in this worktree. Return at most 20 lines with file and line references.',
      tools:['Read','Grep','Glob'], model:'haiku', permissionMode:'dontAsk', background:false, maxTurns:4,
    }};
    const tools = 'Bash,Read,Edit,Write,EnterPlanMode,ExitPlanMode,ToolSearch,WebSearch,WebFetch,TaskStop,Skill,Agent';
    const args = ['-p','Find the fixture.','--model','claude-opus-4-6','--output-format','stream-json','--verbose',
      '--permission-mode','default',
      '--tools',oldList ? tools : tools + ',Grep,Glob',
      '--allowedTools','Agent','--settings',JSON.stringify(settings),'--agents',JSON.stringify(agents)];
    const env = {PATH:process.env.PATH, HOME:home, CLAUDE_CONFIG_DIR:`${home}/.claude`,
      ANTHROPIC_BASE_URL:`http://127.0.0.1:${server.address().port}`, ANTHROPIC_API_KEY:'fake-local-key',
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC:'1', DISABLE_TELEMETRY:'1'};
    const cli = spawn('claude', args, {cwd:tree,env,stdio:['ignore','pipe','inherit']});
    let output = '';
    cli.stdout.on('data', chunk => { output += chunk; });
    const timer = setTimeout(() => cli.kill('SIGKILL'), 30_000);
    const status = await new Promise((ok, reject) => { cli.on('error', reject); cli.on('exit',ok); }).finally(() => clearTimeout(timer));
    if (failure) throw failure;
    assert.equal(status, 0, output.slice(-1500));
    for (const [name, result] of results) console.log(name, result.is_error ? 'denied' : 'passed');
    const check = (name, value, success = true) => {
      const result = results.get(name);
      assert.ok(result, `Missing ${name} result`);
      assert.equal(!result.is_error, success, name);
      assert.ok(JSON.stringify(result.content).includes(value), name);
    };
    check('Grep', oldList ? 'denied' : denyGrep ? 'disabled for this session' : 'kite.txt:1', !oldList && !denyGrep);
    check('Glob', oldList ? 'denied' : 'kite.txt', !oldList);
    check('Read', 'fiber fixture');
    check('Agent', report);
    if (!oldList && !denyGrep) check('main Grep','kite.txt:1');
    assert.equal(turns.get(true), 3);
    console.log(`Report reached the main turn in ${turns.get(true)} child requests.`);
  } finally {
    server.close();
    rmSync(home, {recursive:true,force:true});
  }
}

console.log('Old launch list:');
await run({oldList:true});
console.log('Search tools in the launch list:');
await run();
console.log('A person denies Grep:');
await run({denyGrep:true});
