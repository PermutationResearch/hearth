import { IntegrationError, fail } from './errors.mjs';
import { ApprovalDesk, paymentApprovalTool, requestPaymentApproval } from './approval.mjs';

const ASK_TIMEOUT_MS = 15 * 60 * 1000;
const MAX_OPTIONS = 6;
const MAX_ANSWER = 500;
const nullable = type => ({ type: [type, 'null'] });
// Picking this opens a second card with one required text field.
export const OTHER = 'Something else (type it)';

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
      allow_other: { type: 'boolean', description: `Add a "${OTHER}" choice that opens a text card. Default true.` },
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
  if (args.allow_other !== false && args.options.includes(OTHER)) fail('INPUT_INVALID', `"${OTHER}" is reserved for the typed answer`);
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

const formMode = protocolVersion => (protocolVersion >= '2025-11-25' ? { mode: 'form' } : {});

// Every card has one required field and no optional ones: Codex 0.163.0 will not
// submit a form while an optional text field is empty.
export function choiceForm(ask, protocolVersion) {
  const label = option => (option === ask.recommended ? `${option} (recommended)` : option);
  const values = ask.allowOther ? [...ask.options, OTHER] : ask.options;
  // 2025-11-25 titles choices with oneOf; earlier clients read enum + enumNames.
  const choice = protocolVersion >= '2025-11-25'
    ? { type: 'string', title: 'Choose one', oneOf: values.map(option => ({ const: option, title: label(option) })) }
    : { type: 'string', title: 'Choose one', enum: values, enumNames: values.map(label) };
  return { ...formMode(protocolVersion), message: ask.question, requestedSchema: { type: 'object', properties: { choice }, required: ['choice'] } };
}

export function answerForm(ask, protocolVersion) {
  return {
    ...formMode(protocolVersion),
    message: `${ask.question} Type your answer.`,
    requestedSchema: { type: 'object', properties: { answer: { type: 'string', title: 'Your answer', minLength: 1, maxLength: MAX_ANSWER } }, required: ['answer'] },
  };
}

const outcome = (ask, status, choice = null, answer = null, instruction = null) => ({ status, choice, answer, question: ask.question, options: ask.options, instruction });

// Returns the outcome for decline/cancel, or the accepted content.
function accepted(ask, reply) {
  // Headless clients answer without showing anything (codex exec declines, claude -p cancels),
  // so neither status proves a person decided.
  if (reply?.action === 'decline') return { done: outcome(ask, 'declined', null, null, 'The card was declined, by the person or by a client that cannot show it. Do not go ahead with any option; ask in chat if you still need the choice.') };
  if (reply?.action === 'cancel') return { done: outcome(ask, 'cancelled', null, null, 'The card closed without an answer; some clients do this when they cannot show it. If you still need the choice, ask in chat. Do not pick for them.') };
  if (reply?.action !== 'accept') fail('CLIENT_REPLY_INVALID', 'Elicitation reply needs action accept, decline or cancel');
  const content = reply.content ?? {};
  if (typeof content !== 'object' || Array.isArray(content)) fail('CLIENT_REPLY_INVALID', 'Elicitation content must be an object');
  return { content };
}

// Reads replies strictly: a choice outside the offered list is refused.
function readChoice(ask, reply) {
  const { done, content } = accepted(ask, reply);
  if (done) return done;
  if (content.choice === OTHER && ask.allowOther) return OTHER;
  if (!ask.options.includes(content.choice)) fail('CLIENT_REPLY_INVALID', 'Client returned a choice that was not offered');
  return outcome(ask, 'chosen', content.choice);
}

function readAnswer(ask, reply) {
  const { done, content } = accepted(ask, reply);
  if (done) return done;
  const answer = typeof content.answer === 'string' ? content.answer.trim() : '';
  if (answer.length > MAX_ANSWER) fail('CLIENT_REPLY_INVALID', `Typed answer exceeds ${MAX_ANSWER} characters`);
  if (!answer) return outcome(ask, 'declined', null, null, 'The person chose to type an answer but left it empty. Do not go ahead with any option.');
  return outcome(ask, 'answered', null, answer);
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
    const show = form => peer.request('elicitation/create', form, { signal: stop });
    const picked = readChoice(ask, await show(choiceForm(ask, peer.protocolVersion)));
    if (picked !== OTHER) return picked;
    return readAnswer(ask, await show(answerForm(ask, peer.protocolVersion)));
  } catch (error) {
    if (deadline.signal.aborted && !signal?.aborted) return { ...outcome(ask, 'timed_out'), instruction: 'Nobody answered the card in time. Ask in chat if you still need the choice. Do not pick for them.' };
    // A client that advertises cards but refuses this one (headless, auto mode) still gets the question.
    if (error?.code === 'CLIENT_REQUEST_FAILED') return askInChat(ask, 'The client refused the choice card.');
    throw error instanceof IntegrationError ? error : new IntegrationError('CLIENT_REQUEST_FAILED', String(error?.message ?? error));
  } finally {
    clearTimeout(timer);
  }
}

// stateDir holds the payment approval journal and receipt key.
export function createAskHarness(options = {}) {
  let desk;
  return {
    tools: [askChoiceTool, paymentApprovalTool],
    async call(name, args, { signal, peer } = {}) {
      if (name === askChoiceTool.name) return askChoice(args, { peer, signal, timeout: options.timeout });
      if (name !== paymentApprovalTool.name) fail('TOOL_UNKNOWN', 'Unknown ask tool');
      if (!options.stateDir) fail('APPROVALS_DISABLED', 'Payment approvals need a state directory');
      desk ??= new ApprovalDesk({ directory: options.stateDir, ttlMs: options.approvalTtlMs });
      return requestPaymentApproval(args, { peer, signal, desk, opener: options.opener });
    },
    async close() { await desk?.shutdown(); },
  };
}
