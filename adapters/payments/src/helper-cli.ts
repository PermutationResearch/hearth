import { handleCommand } from './helper.ts';
import { MAX_INPUT, MAX_OUTPUT } from './helper-io.ts';
import { canonical, HelperError, requireThat } from './helper-types.ts';

// Rust owns and joins this bounded, one-command process. No keys or proof logs.
const deadline = setTimeout(() => process.exit(70), 55_000);
deadline.unref();
try {
  let size = 0;
  const chunks: Buffer[] = [];
  for await (const chunk of process.stdin) {
    size += chunk.length;
    requireThat(size <= MAX_INPUT, 'payment helper input exceeds its limit');
    chunks.push(Buffer.from(chunk));
  }
  const value = await handleCommand(JSON.parse(Buffer.concat(chunks).toString('utf8')));
  const output = canonical({ ok: true, value });
  requireThat(Buffer.byteLength(output) <= MAX_OUTPUT, 'payment helper output exceeds its limit');
  process.stdout.write(`${output}\n`);
} catch (error) {
  const message = error instanceof HelperError ? error.message : 'payment helper protocol or infrastructure failure';
  process.stdout.write(`${JSON.stringify({ ok: false, error: message })}\n`);
} finally { clearTimeout(deadline); }
