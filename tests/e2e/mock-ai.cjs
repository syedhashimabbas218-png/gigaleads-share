// Stand-in for Cloudflare Workers AI (Whisper) and the Anthropic Messages API, for tests.
// It validates request shapes strictly and answers in the real response formats.
//
//   node tests/e2e/mock-ai.cjs            (listens on 127.0.0.1:4010)
//
// Point the server at it with:
//   CF_ACCOUNT_ID=test-account CF_API_TOKEN=test-cf-token WORKERS_AI_BASE_URL=http://127.0.0.1:4010/client/v4
//   ANTHROPIC_API_KEY=test-anthropic-key ANTHROPIC_BASE_URL=http://127.0.0.1:4010
const http = require('http');

const PORT = Number(process.env.MOCK_AI_PORT || 4010);
const log = { whisper: [], deepgram: [], messages: [], rejected: [] };

const SEGMENTS = [
  { start: 0.0, end: 2.4, text: ' Hi team, quick update on the checkout fix.' },
  { start: 2.4, end: 4.8, text: ' The Pay now button works on Safari again.' },
  { start: 4.8, end: 7.0, text: ' Please test it on your phone before Friday.' },
];

const OVERVIEW = {
  summary: 'The Pay now button on the checkout page works on Safari again. Everyone should test it on their phone before Friday.',
  chapters: [
    { start_seconds: 0, title: 'Checkout fix' },
    { start_seconds: 4.8, title: 'Testing on phones' },
  ],
  action_items: ['Test the checkout on your phone before Friday'],
  suggested_title: 'Safari checkout fix is ready to test',
};

function reject(res, why) {
  log.rejected.push(why);
  console.log('REJECT', why);
  res.writeHead(400, { 'content-type': 'application/json' });
  res.end(JSON.stringify({ type: 'error', error: { type: 'invalid_request_error', message: why } }));
}

function strictSchema(v, path = '$') {
  if (v && typeof v === 'object') {
    if (v.type === 'object' && v.additionalProperties !== false) return `${path} lacks additionalProperties:false`;
    for (const [k, child] of Object.entries(v)) {
      const err = strictSchema(child, `${path}.${k}`);
      if (err) return err;
    }
  }
  return null;
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    const raw = Buffer.concat(chunks);
    const body = raw.toString('utf8');

    // ---- Deepgram: POST /v1/listen?model=nova-3&... with the raw audio as the body
    if (req.method === 'POST' && req.url.startsWith('/v1/listen')) {
      if (req.headers.authorization !== 'Token test-deepgram-key') {
        res.writeHead(401, { 'content-type': 'application/json' });
        return res.end(JSON.stringify({ err_code: 'INVALID_AUTH', err_msg: 'Invalid credentials.' }));
      }
      const q = new URL(req.url, 'http://x').searchParams;
      if (q.get('model') !== 'nova-3') return reject(res, `deepgram model ${q.get('model')}`);
      for (const k of ['smart_format', 'utterances', 'punctuate']) if (q.get(k) !== 'true') return reject(res, `deepgram ${k} should be true`);
      if (q.get('detect_language') !== 'true' && !q.get('language')) return reject(res, 'deepgram needs detect_language or language');
      if (req.headers['content-type'] !== 'audio/mpeg') return reject(res, `deepgram content-type ${req.headers['content-type']}`);
      const isMp3 = raw.slice(0, 3).toString() === 'ID3' || (raw[0] === 0xff && (raw[1] & 0xe0) === 0xe0);
      if (!isMp3) return reject(res, 'deepgram body is not MP3');
      log.deepgram.push({ bytes: raw.length, query: q.toString() });
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(
        JSON.stringify({
          metadata: { request_id: 'mock', duration: 7.0, channels: 1, models: ['nova-3'] },
          results: {
            channels: [{
              detected_language: 'en',
              language_confidence: 0.97,
              alternatives: [{ transcript: SEGMENTS.map((s) => s.text.trim()).join(' '), confidence: 0.98, words: [] }],
            }],
            utterances: SEGMENTS.map((s, i) => ({ start: s.start, end: s.end, confidence: 0.97, channel: 0, transcript: s.text.trim(), words: [], speaker: 0, id: `u${i}` })),
          },
        }),
      );
    }

    if (req.method === 'GET' && req.url === '/__log') {
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify(log));
    }
    let json;
    try {
      json = JSON.parse(body || '{}');
    } catch {
      return reject(res, 'body is not JSON');
    }

    // ---- Workers AI: POST /client/v4/accounts/{account}/ai/run/@cf/openai/whisper-large-v3-turbo
    const m = /^\/client\/v4\/accounts\/([^/]+)\/ai\/run\/(.+)$/.exec(req.url);
    if (req.method === 'POST' && m) {
      if (req.headers.authorization !== 'Bearer test-cf-token') {
        res.writeHead(401, { 'content-type': 'application/json' });
        return res.end(JSON.stringify({ success: false, errors: [{ code: 10000, message: 'Authentication error' }] }));
      }
      if (m[1] !== 'test-account') return reject(res, `wrong account ${m[1]}`);
      if (m[2] !== '@cf/openai/whisper-large-v3-turbo') return reject(res, `wrong model ${m[2]}`);
      if (typeof json.audio !== 'string') return reject(res, 'audio must be a base64 string');
      const audio = Buffer.from(json.audio, 'base64');
      const isMp3 = audio.slice(0, 3).toString() === 'ID3' || (audio[0] === 0xff && (audio[1] & 0xe0) === 0xe0);
      if (!isMp3) return reject(res, 'audio is not MP3');
      if (json.vad_filter !== true) return reject(res, 'vad_filter should be true');
      log.whisper.push({ bytes: audio.length, task: json.task, vad_filter: json.vad_filter });
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(
        JSON.stringify({
          result: {
            text: SEGMENTS.map((s) => s.text).join(''),
            word_count: 24,
            segments: SEGMENTS.map((s) => ({ ...s, temperature: 0, avg_logprob: -0.2, compression_ratio: 1.3, no_speech_prob: 0.01, words: [] })),
            transcription_info: { language: 'en', language_probability: 0.98, duration: 7.0, duration_after_vad: 7.0 },
            vtt: 'WEBVTT\n\n',
          },
          success: true,
          errors: [],
          messages: [],
        }),
      );
    }

    // ---- Anthropic Messages API
    if (req.method === 'POST' && req.url === '/v1/messages') {
      if (req.headers['x-api-key'] !== 'test-anthropic-key') {
        res.writeHead(401, { 'content-type': 'application/json' });
        return res.end(JSON.stringify({ type: 'error', error: { type: 'authentication_error', message: 'invalid x-api-key' } }));
      }
      if (req.headers['anthropic-version'] !== '2026-10-21') return reject(res, `anthropic-version ${req.headers['anthropic-version']}`);
      if (json.model !== 'claude-haiku-5-5') return reject(res, `model ${json.model}`);
      if (!(json.max_tokens > 0)) return reject(res, 'max_tokens missing');
      if ('temperature' in json || 'top_p' in json || 'top_k' in json) return reject(res, 'sampling params are not allowed');
      if (json.thinking && json.thinking.type === 'enabled') return reject(res, 'budget_tokens thinking is removed');
      const oc = json.output_config || {};
      if (oc.effort !== 'low') return reject(res, `effort ${oc.effort}`);
      if (!oc.format || oc.format.type !== 'json_schema' || !oc.format.schema) return reject(res, 'output_config.format json_schema missing');
      const schemaErr = strictSchema(oc.format.schema);
      if (schemaErr) return reject(res, schemaErr);
      const msg = json.messages && json.messages[0];
      if (!msg || msg.role !== 'user' || typeof msg.content !== 'string' || !msg.content.includes('[0:00]')) return reject(res, 'user message should carry the timestamped transcript');
      if (typeof json.system !== 'string' || !json.system.includes('same language')) return reject(res, 'system prompt missing');
      log.messages.push({ model: json.model, effort: oc.effort, chars: msg.content.length });
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(
        JSON.stringify({
          id: 'msg_mock_01',
          type: 'message',
          role: 'assistant',
          model: json.model,
          content: [
            { type: 'thinking', thinking: '', signature: 'mock-signature' },
            { type: 'text', text: JSON.stringify(OVERVIEW) },
          ],
          stop_reason: 'end_turn',
          stop_sequence: null,
          stop_details: null,
          usage: { input_tokens: 412, output_tokens: 96 },
        }),
      );
    }

    res.writeHead(404);
    res.end('not found');
  });
});

server.listen(PORT, '127.0.0.1', () => console.log(`mock AI listening on http://127.0.0.1:${PORT}`));
