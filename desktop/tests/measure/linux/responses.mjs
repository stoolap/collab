// A fake Responses service that answers 20 words/s; no credentials or requests off host.
import {createServer} from 'node:http';
import {setTimeout as delay} from 'node:timers/promises';

let words = 0;
const sse = event => `data: ${JSON.stringify(event)}\n\n`;
const fake = createServer((request, response) => {
  if (request.url === '/words') return response.end(String(words));
  request.resume().on('end', async () => {
    response.writeHead(200, {'content-type': 'text/event-stream'});
    let text = '';
    const section = process.env.TRIAL_SECTION;
    const limit = section === 'cpu' ? 1800 : section === 'close' ? 120 : 1;
    for (let i = 0; i < limit && !response.destroyed; i++) {
      const delta = i % 15 === 14 ? 'fixture.\n\n' : 'words ';
      text += delta;
      words++;
      response.write(sse({type: 'response.output_text.delta', delta}));
      await delay(50);
    }
    response.write(sse({type: 'response.output_item.done', item: {type: 'message', role: 'assistant', content: [{type: 'output_text', text}]}}));
    response.end(sse({type: 'response.completed', response: {usage: {input_tokens: 100, input_tokens_details: {cached_tokens: 0}, output_tokens: 10, output_tokens_details: {reasoning_tokens: 0}}}}));
  });
}).listen(0, '127.0.0.1', () => console.log(fake.address().port));
