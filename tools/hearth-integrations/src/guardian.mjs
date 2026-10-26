import { fail } from './errors.mjs';

export const FORMAT = 'hearth.integration.v1';
export const LIMITS = Object.freeze({ actions: 16, fields: 12, origins: 8, inputChars: 1024, textChars: 2000, rows: 50, timeout: 10000, totalTimeout: 30000 });
const RESERVED = new Set(['__proto__', 'constructor', 'prototype']);
const ROLES = new Set(['button', 'link', 'textbox', 'searchbox', 'heading', 'listitem', 'row', 'cell', 'article', 'status', 'paragraph']);
export function object(value, label) {
  if (!value || Array.isArray(value) || typeof value !== 'object' || ![Object.prototype, null].includes(Object.getPrototypeOf(value))) fail('PLAN_INVALID', `${label} must be an object`);
  return value;
}
export function keys(value, required, optional = [], label = 'object') {
  object(value, label);
  for (const key of Object.keys(value)) if (!required.includes(key) && !optional.includes(key)) fail('PLAN_INVALID', `Unknown ${label} field: ${key}`);
  for (const key of required) if (!Object.hasOwn(value, key)) fail('PLAN_INVALID', `Missing ${label} field: ${key}`);
}
export function text(value, label, max = 1024) {
  if (typeof value !== 'string' || !value.length || value.length > max || /[\u0000-\u001f]/u.test(value)) fail('PLAN_INVALID', `${label} must be nonempty text, at most ${max} characters`);
}
export function identifier(value, label = 'identifier') {
  if (typeof value !== 'string' || !/^[a-z][a-z0-9_]{0,47}$/u.test(value) || RESERVED.has(value)) fail('PLAN_INVALID', `Invalid ${label}`);
}
function integer(value, min, max, label) {
  if (!Number.isSafeInteger(value) || value < min || value > max) fail('PLAN_INVALID', `${label} must be an integer from ${min} to ${max}`);
}
export function checkOrigins(origins) {
  if (!Array.isArray(origins) || origins.length < 1 || origins.length > LIMITS.origins || new Set(origins).size !== origins.length) fail('PLAN_INVALID', 'Specify 1–8 unique exact origins');
  for (const origin of origins) {
    let url;
    try { url = new URL(origin); } catch { fail('PLAN_INVALID', 'Invalid origin'); }
    if (!['http:', 'https:'].includes(url.protocol) || url.origin !== origin || url.username || url.password) fail('PLAN_INVALID', 'Origins must be exact HTTP(S) origins, with no path, credentials, or trailing slash');
  }
  return origins;
}
export function checkRequest(rawUrl, method, origins) {
  if (!['GET', 'HEAD'].includes(method)) fail('METHOD_DENIED', `Unsupported request method: ${method}`, { method });
  let url;
  try { url = new URL(rawUrl); } catch { fail('URL_DENIED', 'Invalid request URL'); }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) fail('URL_DENIED', 'Only HTTP(S) URLs without credentials are supported');
  if (!origins.includes(url.origin)) fail('ORIGIN_DENIED', `Origin is not approved: ${url.origin}`, { origin: url.origin });
  return url;
}
function stringSchema(schema, max, label) {
  keys(schema, ['type', 'maxLength'], ['minLength', 'enum'], label);
  if (schema.type !== 'string') fail('PLAN_INVALID', `${label} must describe a string`);
  integer(schema.maxLength, 1, max, `${label}.maxLength`);
  if (schema.minLength !== undefined) integer(schema.minLength, 0, schema.maxLength, `${label}.minLength`);
  if (schema.enum !== undefined) {
    if (!Array.isArray(schema.enum) || !schema.enum.length || schema.enum.length > 32 || new Set(schema.enum).size !== schema.enum.length) fail('PLAN_INVALID', 'Invalid enum');
    for (const item of schema.enum) if (typeof item !== 'string' || item.length > schema.maxLength || item.length < (schema.minLength ?? 0)) fail('PLAN_INVALID', 'Enum violates string bounds');
  }
}
export function checkSchema(schema, output = false) {
  keys(schema, ['type', 'properties', 'required', 'additionalProperties'], [], 'schema');
  if (schema.type !== 'object' || schema.additionalProperties !== false) fail('PLAN_INVALID', 'Schemas must be strict objects');
  object(schema.properties, 'schema properties');
  const fields = Object.keys(schema.properties);
  if (fields.length > LIMITS.fields || !Array.isArray(schema.required) || new Set(schema.required).size !== fields.length || schema.required.length !== fields.length || !fields.every(field => schema.required.includes(field))) fail('PLAN_INVALID', 'All schema fields must be required (at most 12)');
  for (const field of fields) {
    identifier(field, 'schema property');
    const property = schema.properties[field];
    if (output && property?.type === 'array') {
      keys(property, ['type', 'items', 'maxItems'], ['minItems'], 'array schema');
      integer(property.maxItems, 1, LIMITS.rows, 'maxItems');
      if (property.minItems !== undefined) integer(property.minItems, 0, property.maxItems, 'minItems');
      stringSchema(property.items, LIMITS.textChars, 'array item');
    } else stringSchema(property, output ? LIMITS.textChars : LIMITS.inputChars, field);
  }
  return schema;
}
export function validateData(schema, value, code = 'INPUT_INVALID') {
  if (!value || Array.isArray(value) || typeof value !== 'object') fail(code, 'Expected an object');
  const fields = Object.keys(schema.properties);
  if (Object.keys(value).length !== fields.length || !fields.every(key => Object.hasOwn(value, key))) fail(code, 'Object fields must exactly match the schema');
  const validateString = (spec, item, key) => {
    if (typeof item !== 'string' || item.length > spec.maxLength || item.length < (spec.minLength ?? 0) || (spec.enum && !spec.enum.includes(item))) fail(code, `Field ${key} violates string schema`);
  };
  for (const field of fields) {
    const spec = schema.properties[field];
    if (spec.type === 'array') {
      if (!Array.isArray(value[field]) || value[field].length > spec.maxItems || value[field].length < (spec.minItems ?? 0)) fail(code, `Field ${field} violates array schema`);
      for (const item of value[field]) validateString(spec.items, item, field);
    } else validateString(spec, value[field], field);
  }
  return value;
}
export function checkSelector(selector) {
  object(selector, 'selector');
  if (Object.hasOwn(selector, 'testId')) {
    keys(selector, ['testId'], [], 'selector'); text(selector.testId, 'testId', 160);
  } else {
    keys(selector, ['role', 'name'], [], 'selector');
    if (!ROLES.has(selector.role)) fail('PLAN_INVALID', 'Unsupported selector role');
    text(selector.name, 'accessible name', 160);
  }
  return selector;
}
export function checkBinding(binding, schema) {
  object(binding, 'binding');
  if (Object.hasOwn(binding, 'input')) {
    keys(binding, ['input'], [], 'binding');
    identifier(binding.input, 'binding input');
    if (!Object.hasOwn(schema.properties, binding.input)) fail('PLAN_INVALID', 'Binding references an unknown input');
  } else {
    keys(binding, ['literal'], [], 'binding');
    if (typeof binding.literal !== 'string' || binding.literal.length > LIMITS.inputChars) fail('PLAN_INVALID', 'Literal must be bounded text');
  }
}
export function bind(binding, inputs) { return Object.hasOwn(binding, 'input') ? inputs[binding.input] : binding.literal; }
export function navigationUrl(spec, inputs, origins) {
  const url = new URL(spec.path, spec.origin);
  if (url.origin !== spec.origin) fail('URL_DENIED', 'Navigation path cannot change origin');
  for (const [key, value] of Object.entries(spec.query)) url.searchParams.set(key, bind(value, inputs));
  checkRequest(url.href, 'GET', origins);
  return url.href;
}
export function checkAction(action, plan) {
  object(action, 'action');
  switch (action.kind) {
    case 'navigate': {
      keys(action, ['kind', 'url'], [], 'navigate action');
      keys(action.url, ['origin', 'path', 'query'], [], 'navigation URL');
      checkRequest(action.url.origin, 'GET', plan.origins);
      if (typeof action.url.path !== 'string' || !action.url.path.startsWith('/') || action.url.path.startsWith('//') || /[?#\\\u0000-\u0020]/u.test(action.url.path) || action.url.path.length > 1024) fail('PLAN_INVALID', 'Path must be a bounded absolute path without query or fragment');
      object(action.url.query, 'query');
      if (Object.keys(action.url.query).length > LIMITS.fields) fail('PLAN_INVALID', 'Too many query bindings');
      for (const [key, value] of Object.entries(action.url.query)) { identifier(key, 'query name'); checkBinding(value, plan.inputSchema); }
      navigationUrl(action.url, Object.fromEntries(Object.keys(plan.inputSchema.properties).map(key => [key, 'validation'])), plan.origins);
      break;
    }
    case 'fill':
      keys(action, ['kind', 'selector', 'value'], [], 'fill action');
      checkSelector(action.selector); checkBinding(action.value, plan.inputSchema); break;
    case 'click':
      keys(action, ['kind', 'selector'], [], 'click action'); checkSelector(action.selector); break;
    case 'extract': {
      keys(action, ['kind', 'field', 'selector', 'maxChars'], ['maxItems', 'emptySelector'], 'extract action');
      checkSelector(action.selector);
      identifier(action.field, 'extraction field');
      const property = plan.outputSchema.properties[action.field];
      if (!property) fail('PLAN_INVALID', 'Extraction references an unknown output field');
      integer(action.maxChars, 1, property.type === 'array' ? property.items.maxLength : property.maxLength, 'maxChars');
      if (Object.hasOwn(action, 'emptySelector')) {
        if (property.type !== 'array' || (property.minItems ?? 0) > 0) fail('PLAN_INVALID', 'An empty-state selector requires an array schema that permits zero items');
        checkSelector(action.emptySelector);
      }
      if (property.type === 'array') integer(action.maxItems, 1, property.maxItems, 'maxItems');
      else if (Object.hasOwn(action, 'maxItems')) fail('PLAN_INVALID', 'Scalar extraction cannot have maxItems');
      break;
    }
    default: fail('PLAN_INVALID', 'Unknown action kind');
  }
  return action;
}
export function checkPlan(plan) {
  keys(plan, ['format', 'id', 'description', 'origins', 'inputSchema', 'outputSchema', 'actions'], [], 'plan');
  if (plan.format !== FORMAT) fail('PLAN_INVALID', 'Unsupported plan format');
  identifier(plan.id, 'tool id'); text(plan.description, 'description', 500);
  checkOrigins(plan.origins); checkSchema(plan.inputSchema); checkSchema(plan.outputSchema, true);
  if (!Array.isArray(plan.actions) || !plan.actions.length || plan.actions.length > LIMITS.actions || plan.actions[0]?.kind !== 'navigate') fail('PLAN_INVALID', 'Plan must start with navigation and contain 1–16 actions');
  const extracted = [];
  for (const action of plan.actions) { checkAction(action, plan); if (action.kind === 'extract') extracted.push(action.field); }
  const expected = Object.keys(plan.outputSchema.properties);
  if (new Set(extracted).size !== extracted.length || extracted.length !== expected.length || !expected.every(field => extracted.includes(field))) fail('PLAN_INVALID', 'Each output field needs exactly one extraction');
  if (JSON.stringify(plan).length > 65536) fail('PLAN_INVALID', 'Plan exceeds 64 KiB');
  return plan;
}
