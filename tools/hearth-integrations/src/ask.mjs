import { IntegrationError, fail } from './errors.mjs';

const ASK_TIMEOUT_MS = 15 * 60 * 1000;
const MAX_OPTIONS = 6;
const MAX_ANSWER = 500;
const nullable = type => ({ type: [type, 'null'] });

// The card only offers choices; it never moves money or approves anything.
// A recommendation is shown in the label and is never preselected.
export const askChoiceTool = {
  name: 'ask_choice',
  description: 'Ask the person to pick one option on a card in their client, mid-task. If the client cannot show the card, returns status "ask_in_chat" with the question for you to ask in plain text. A pick is a preference, not approval to spend or sign.',
  inputSchema: {
    type: 'object',
    properties: {
      question: { type: 'string', minLength: 1, maxLength: 300 },
      options: { type: 'array', items: { type: 'string', minLength: 1, maxLength: 120 }, minItems: 2, maxItems: MAX_OPTIONS },
      recommended: { type: 'string', maxLength: 120, description: 'One of options, labelled "(recommended)". Never preselected.' },
      allow_other: { type: 'boolean', description: 'Offer a free-text answer. Default true.' },
    },
    required: ['question', 'options'],
    additionalProperties: false,
  },
  outputSchema: {
    type: 'object',
    properties: {
      status: { type: 'string', enum: ['chosen', 'answered', 'declined', 'cancelled', 'timed_out', 'ask_in_chat'] },
      choice: nullable('string'),
      answer: nullable('string'),
      question: { type: 'string' },
      options: { type: 'array', items: { type: 'string' } },
      instruction: nullable('string'),
    },
    required: ['status', 'choice', 'answer', 'question', 'options', 'instruction'],
    additionalProperties: false,
  },
};

function text(value, label, max) {
  if (typeof value !== 'string' || !value.trim() || value.length > max || /[\u0000-\u001f]/u.test(value)) fail('INPUT_INVALID', `${label} must be nonempty text, at most ${max} characters`);
}
function checkAsk(args) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) fail('INPUT_INVALID', 'ask_choice arguments must be an object');
  const unknown = Object.keys(args).find(key => !['question', 'options', 'recommended', 'allow_other'].includes(key));
  if (unknown) fail('INPUT_INVALID', `Unknown ask_choice field: ${unknown}`);
  text(args.question, 'question', 300);
  if (!Array.isArray(args.options) || args.options.length < 2 || args.options.length > MAX_OPTIONS) fail('INPUT_INVALID', `options must list 2 to ${MAX_OPTIONS} choices`);
  for (const option of args.options) text(option, 'option', 120);
  if (new Set(args.options).size !== args.options.length) fail('INPUT_INVALID', 'options must be distinct');
  if (args.recommended !== undefined && !args.options.includes(args.recommended)) fail('INPUT_INVALID', 'recommended must be one of options');
  if (args.allow_other !== undefined && typeof args.allow_other !== 'boolean') fail('INPUT_INVALID', 'allow_other must be a boolean');
  return { question: args.question, options: args.options, recommended: args.recommended, allowOther: args.allow_other ?? true };
}

// Form elicitation needs `elicitation: {}` (2025-06-18) or `elicitation.form` (2025-11-25).
export function canShowCard(peer) {
  const elicitation = peer?.capabilities?.elicitation;
  if (!elicitation || typeof elicitation !== 'object') return false;
  return elicitation.form !== undefined || elicitation.url === undefined;
}

export function choiceForm(ask, protocolVersion) {
  const label = option => (option === ask.recommended ? `${option} (recommended)` : option);
  // 2025-11-25 titles choices with oneOf; earlier clients read enum + enumNames.
  const choice = protocolVersion >= '2025-11-25'
    ? { type: 'string', title: 'Choose one', oneOf: ask.options.map(option => ({ const: option, title: label(option) })) }
    : { type: 'string', title: 'Choose one', enum: ask.options, enumNames: ask.options.map(label) };
  const properties = { choice };
  if (ask.allowOther) properties.other = { type: 'string', title: 'Or type your answer', maxLength: MAX_ANSWER };
  return {
    ...(protocolVersion >= '2025-11-25' ? { mode: 'form' } : {}),
    message: ask.question,
    requestedSchema: { type: 'object', properties, ...(ask.allowOther ? {} : { required: ['choice'] }) },
  };
}

// Reads the client's reply strictly: a choice outside the offered list is refused.
export function readReply(ask, reply) {
  const result = (status, choice = null, answer = null, instruction = null) => ({ status, choice, answer, question: ask.question, options: ask.options, instruction });
  // Headless clients answer without showing anything (codex exec declines, claude -p cancels),
  // so neither status proves a person decided.
  if (reply?.action === 'decline') return result('declined', null, null, 'The card was declined, by the person or by a client that cannot show it. Do not go ahead with any option; ask in chat if you still need the choice.');
  if (reply?.action === 'cancel') return result('cancelled', null, null, 'The card closed without an answer; some clients do this when they cannot show it. If you still need the choice, ask in chat. Do not pick for them.');
  if (reply?.action !== 'accept') fail('CLIENT_REPLY_INVALID', 'Elicitation reply needs action accept, decline or cancel');
  const content = reply.content ?? {};
  if (typeof content !== 'object' || Array.isArray(content)) fail('CLIENT_REPLY_INVALID', 'Elicitation content must be an object');
  const choice = content.choice === undefined || content.choice === '' ? null : content.choice;
  if (choice !== null && !ask.options.includes(choice)) fail('CLIENT_REPLY_INVALID', 'Client returned a choice that was not offered');
  const other = ask.allowOther && typeof content.other === 'string' ? content.other.trim() : '';
  if (other.length > MAX_ANSWER) fail('CLIENT_REPLY_INVALID', `Typed answer exceeds ${MAX_ANSWER} characters`);
  if (other) return result('answered', choice, other);
  if (choice !== null) return result('chosen', choice);
  return result('declined', null, null, 'The person submitted no choice. Do not go ahead with any option.');
}

function askInChat(ask, why) {
  const listed = ask.options.map((option, index) => `${index + 1}. ${option === ask.recommended ? `${option} (recommended)` : option}`).join('; ');
  return {
    status: 'ask_in_chat', choice: null, answer: null, question: ask.question, options: ask.options,
    instruction: `${why} Ask the person in chat: "${ask.question}" Options: ${listed}.${ask.allowOther ? ' They may also type their own answer.' : ''} Do not pick for them.`,
  };
}

export async function askChoice(args, { peer, signal, timeout = ASK_TIMEOUT_MS } = {}) {
  const ask = checkAsk(args);
  if (!canShowCard(peer)) return askInChat(ask, 'This client cannot show a choice card.');
  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), timeout);
  const stop = signal ? AbortSignal.any([signal, deadline.signal]) : deadline.signal;
  try {
    return readReply(ask, await peer.request('elicitation/create', choiceForm(ask, peer.protocolVersion), { signal: stop }));
  } catch (error) {
    if (deadline.signal.aborted && !signal?.aborted) return { ...readReply(ask, { action: 'cancel' }), status: 'timed_out', instruction: 'Nobody answered the card in time. Ask in chat if you still need the choice. Do not pick for them.' };
    // A client that advertises cards but refuses this one (headless, auto mode) still gets the question.
    if (error?.code === 'CLIENT_REQUEST_FAILED') return askInChat(ask, 'The client refused the choice card.');
    throw error instanceof IntegrationError ? error : new IntegrationError('CLIENT_REQUEST_FAILED', String(error?.message ?? error));
  } finally {
    clearTimeout(timer);
  }
}

export function createAskHarness(options = {}) {
  return {
    tools: [askChoiceTool],
    async call(name, args, { signal, peer } = {}) {
      if (name !== askChoiceTool.name) fail('TOOL_UNKNOWN', 'Unknown ask tool');
      return askChoice(args, { peer, signal, timeout: options.timeout });
    },
    async close() {},
  };
}
