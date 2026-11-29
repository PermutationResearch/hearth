#!/usr/bin/env node
// Check only the files supplied by pre-commit, using the console's TypeScript 7 API.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const consoleRoot = resolve(root, 'web/console');
const require = createRequire(resolve(consoleRoot, 'package.json'));
const { API } = require('typescript/unstable/sync');
const { SyntaxKind, LanguageVariant, createScanner } = require('typescript/unstable/ast');
let api;
const findings = [];
const strictFlags = ['noImplicitAny', 'noImplicitThis', 'strictBindCallApply', 'strictBuiltinIteratorReturn', 'strictFunctionTypes', 'strictNullChecks', 'strictPropertyInitialization', 'useUnknownInCatchVariables', 'alwaysStrict'];
try {
  for (const file of process.argv.slice(2)) {
    const absolute = resolve(file);
    if (/\/tsconfig(?:\.[^/]+)?\.json$/u.test(absolute)) {
      api ??= new API({ cwd: consoleRoot });
      const options = api.parseConfigFile(absolute).options;
      if (options.strict !== true || strictFlags.some(flag => options[flag] === false)) findings.push(`${file}: strict TypeScript options are required`);
      continue;
    }
    if (!/\.tsx?$/u.test(file)) continue;
    const text = readFileSync(absolute, 'utf8');
    if (/@ts-(ignore|nocheck)\b/u.test(text)) {
      const scanner = createScanner(false, LanguageVariant.Standard, text);
      let previous = -1;
      for (let token = scanner.scan(); token !== SyntaxKind.EndOfFile; token = scanner.scan()) {
        const end = scanner.getTokenEnd();
        // TypeScript 7's standalone scanner needs parser context for some JSX/template tokens.
        if (end <= previous) { scanner.setText(text, end + 1); continue; }
        previous = end;
        if ((token === SyntaxKind.SingleLineCommentTrivia || token === SyntaxKind.MultiLineCommentTrivia) && /@ts-(ignore|nocheck)\b/u.test(scanner.getTokenText())) findings.push(`${file}: TypeScript suppression is prohibited`);
      }
    }
    if (!/\bany\b/u.test(text)) continue;
    api ??= new API({ cwd: consoleRoot });
    const snapshot = api.updateSnapshot({ openFiles: [absolute] });
    try {
      const source = snapshot.getDefaultProjectForFile(absolute)?.program.getSourceFile(absolute);
      if (!source) throw new Error(`TypeScript could not parse ${file}`);
      function visit(node) {
        if (node.kind === SyntaxKind.AnyKeyword) findings.push(`${file}: explicit any is prohibited`);
        node.forEachChild(visit);
      }
      visit(source);
    } finally { snapshot.dispose(); }
  }
} catch (error) {
  findings.push(`TypeScript safety check failed: ${error.message}`);
} finally { api?.close(); }
if (findings.length) { console.error(findings.join('\n')); process.exitCode = 1; }
