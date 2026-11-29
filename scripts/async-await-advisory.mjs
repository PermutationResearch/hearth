#!/usr/bin/env node
// Narrow, warning-only candidates; this does not infer effects or rewrite code.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const suppression = 'async-await-sequential-ignore';
const reported = new Set();
function report(file, line, next, language) {
  const key = `${file}:${line}:${next}`;
  if (reported.has(key)) return;
  reported.add(key);
  const suggestion = language === 'Rust' ? 'tokio::join! or tokio::try_join!' : 'Promise.all';
  console.log(`${relative(process.cwd(), file) || file}:${line}: potentially independent sequential awaits (next at line ${next}); review ${suggestion}, effects, ordering, errors and cancellation`);
}
function ignored(lines, first, second) {
  return [first - 2, first - 1, second - 1].some(i => lines[i]?.includes(suppression));
}

// Replace comments and literals with spaces while preserving source lines.
function maskRust(text) {
  const out = text.split('');
  const hide = (start, end) => { for (let j = start; j < end; j++) if (text[j] !== '\n' && text[j] !== '\r') out[j] = ' '; };
  for (let i = 0; i < text.length;) {
    const start = i;
    if (text.startsWith('//', i)) {
      i = text.indexOf('\n', i); if (i < 0) i = text.length;
    } else if (text.startsWith('/*', i)) {
      i += 2; let depth = 1;
      while (i < text.length && depth) {
        if (text.startsWith('/*', i)) { depth++; i += 2; }
        else if (text.startsWith('*/', i)) { depth--; i += 2; }
        else i++;
      }
    } else {
      const raw = text.slice(i).match(/^(?:b|c)?r(#{0,255})"/u);
      if (raw && (i === 0 || !/[\w]/u.test(text[i - 1]))) {
        const close = `"${raw[1]}`; const end = text.indexOf(close, i + raw[0].length);
        i = end < 0 ? text.length : end + close.length;
      } else if (text[i] === '"' || (text[i] === "'" && /^'(?:\\.|[^'\\\r\n])'/u.test(text.slice(i)))) {
        const quote = text[i++];
        while (i < text.length) { if (text[i] === '\\') i += 2; else if (text[i++] === quote) break; }
      } else { i++; continue; }
    }
    hide(start, Math.min(i, text.length));
  }
  return out.join('');
}
function checkRust(file, text) {
  const original = text.split(/\r?\n/u);
  const lines = maskRust(text).split(/\r?\n/u);
  let previous;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!line.trim()) continue;
    const match = line.match(/^\s*let\s+(?:mut\s+)?([A-Za-z_][A-Za-z_0-9]*)\s*=\s*(.+)\.await\s*\??\s*;\s*$/u);
    if (!match || !match[2].includes('(') || /&\s*mut\b/u.test(match[2])) { previous = undefined; continue; }
    const current = { name: match[1], expression: match[2], line: i + 1 };
    if (previous && !new RegExp(`\\b${previous.name}\\b`, 'u').test(current.expression) && !ignored(original, previous.line, current.line)) report(file, previous.line, current.line, 'Rust');
    previous = current;
  }
}

function identifierIn(node, name, kinds) {
  let found = false;
  function visit(child) {
    if (child.kind === kinds.Identifier && child.text === name) { found = true; return; }
    child.forEachChild(visit);
  }
  visit(node);
  return found;
}
function checkTypeScript(file, text, api, kinds) {
  const snapshot = api.updateSnapshot({ openFiles: [file] });
  try {
    const source = snapshot.getDefaultProjectForFile(file)?.program.getSourceFile(file);
    if (!source) throw new Error('TypeScript could not parse the file');
    const lines = text.split(/\r?\n/u);
    function binding(statement) {
      if (statement.kind !== kinds.VariableStatement) return;
      const declarations = statement.declarationList.declarations;
      if (declarations.length !== 1) return;
      const decl = declarations[0], init = decl.initializer;
      if (decl.name.kind !== kinds.Identifier || init?.kind !== kinds.AwaitExpression || init.expression.kind !== kinds.CallExpression) return;
      return { name: decl.name.text, expression: init.expression, line: text.slice(0, decl.name.pos).split('\n').length };
    }
    function visit(node) {
      if (node.kind === kinds.Block || node.kind === kinds.SourceFile) {
        const statements = node.statements;
        for (let i = 1; i < statements.length; i++) {
          const first = binding(statements[i - 1]), second = binding(statements[i]);
          if (first && second && !identifierIn(second.expression, first.name, kinds) && !ignored(lines, first.line, second.line)) report(file, first.line, second.line, 'TypeScript');
        }
      }
      node.forEachChild(visit);
    }
    visit(source);
  } finally { snapshot.dispose(); }
}

let api;
try {
  for (const arg of process.argv.slice(2)) {
    if (!/\.(?:rs|ts|tsx)$/u.test(arg)) continue;
    const file = resolve(arg);
    try {
      const text = readFileSync(file, 'utf8');
      if ((text.match(/\bawait\b/gu) ?? []).length < 2) continue;
      if (file.endsWith('.rs')) checkRust(file, text);
      else {
        const require = createRequire(resolve(root, 'web/console/package.json'));
        const { API } = require('typescript/unstable/sync');
        const { SyntaxKind } = require('typescript/unstable/ast');
        api ??= new API({ cwd: root });
        checkTypeScript(file, text, api, SyntaxKind);
      }
    } catch (error) { console.error(`${arg}: async-await advisory could not inspect file: ${error.message}`); }
  }
} finally { api?.close(); }
