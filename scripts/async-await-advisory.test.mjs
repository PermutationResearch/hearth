import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

const lint = resolve('scripts/async-await-advisory.mjs');
function check(t, extension, source) {
  const directory = mkdtempSync(join(tmpdir(), 'hearth-async-lint-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const file = join(directory, `sample.${extension}`);
  writeFileSync(file, source);
  const result = spawnSync(process.execPath, [lint, file], { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
  assert.doesNotMatch(result.stderr, /could not inspect/, result.stderr);
  assert.equal(readFileSync(file, 'utf8'), source, 'advisory must not rewrite source');
  return result.stdout + result.stderr;
}
for (const [language, extension, candidate, dependent, ignored] of [
  ['Rust', 'rs', 'async fn f() {\n  let a = read_one(id).await?;\n  let b = read_two(id).await?;\n}\n', 'async fn f() {\n  let a = read_one(id).await?;\n  let b = read_two(a).await?;\n}\n', 'async fn f() {\n  let a = read_one(id).await?; // async-await-sequential-ignore\n  let b = read_two(id).await?;\n}\n'],
  ['TypeScript', 'ts', 'async function f() {\n  const a = await readOne(id);\n  const b = await readTwo(id);\n}\n', 'async function f() {\n  const a = await readOne(id);\n  const b = await readTwo(a);\n}\n', 'async function f() {\n  const a = await readOne(id); // async-await-sequential-ignore\n  const b = await readTwo(id);\n}\n'],
]) {
  test(`${language}: independent adjacent calls warn without blocking`, t => assert.match(check(t, extension, candidate), /potentially independent sequential awaits/));
  test(`${language}: a data dependency is not reported`, t => assert.doesNotMatch(check(t, extension, dependent), /potentially independent sequential awaits/));
  test(`${language}: documented suppression silences a candidate`, t => assert.doesNotMatch(check(t, extension, ignored), /potentially independent sequential awaits/));
}
test('Rust: strings and comments do not produce candidates', t => assert.doesNotMatch(check(t, 'rs', '/*\nlet a = f().await;\nlet b = g().await;\n*/\nlet text = "let x = f().await;";\n'), /potentially independent sequential awaits/));
test('TypeScript: separate scopes and strings do not produce candidates', t => assert.doesNotMatch(check(t, 'ts', 'async function f() { const a = await f1(); }\nasync function g() { const b = await f2(); }\nconst s = "const a = await f1(); const b = await f2();";\n'), /potentially independent sequential awaits/));

test('Rust: mutable borrows are left for manual analysis', t => assert.doesNotMatch(check(t, 'rs', 'async fn f() {\n  let a = read(&mut state).await;\n  let b = write(&mut state).await;\n}\n'), /potentially independent sequential awaits/));

test('Rust: raw strings containing fake bindings are ignored', t => assert.doesNotMatch(check(t, 'rs', 'const TEXT: &str = r#"\nlet a = f().await;\nlet b = g().await;\n"#;\n'), /potentially independent sequential awaits/));
test('TypeScript: intervening statements prevent a warning', t => assert.doesNotMatch(check(t, 'ts', 'async function f() {\n  const a = await one();\n  log(a);\n  const b = await two();\n}\n'), /potentially independent sequential awaits/));
