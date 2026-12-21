import assert from 'node:assert/strict';
import test from 'node:test';
import { runInThisContext } from 'node:vm';

console.log(JSON.stringify({ node: process.version, v8: process.versions.v8 }));
assert.equal(process.version, 'v24.24.0');

function sites(error) {
  const previous = Error.prepareStackTrace;
  try {
    Error.prepareStackTrace = (_, frames) => frames;
    return error.stack;
  } finally {
    Error.prepareStackTrace = previous;
  }
}

function inspect(site, file, name, line, column, suspended) {
  assert.ok(site, `missing frame for ${file}`);
  const fields = {
    file: site.getFileName(),
    name: site.getFunctionName(),
    line: site.getLineNumber(),
    column: site.getColumnNumber(),
    suspended: site.isAsync(),
  };
  assert.deepEqual(fields, { file, name, line, column, suspended });
  const rendered = site.toString();
  console.log(JSON.stringify({ ...fields, rendered }));
  return Buffer.from(rendered);
}

function named(file, name) {
  const fn = runInThisContext('(function () { return (\n        new Error()); })', { filename: file });
  Object.defineProperty(fn, 'name', { value: name });
  const [site] = sites(fn());
  assert.ok(site?.isToplevel(), 'expected a call without a receiver');
  return inspect(site, file, name, 2, 9, false);
}

function anonymous(file, line, column) {
  const code = '\n'.repeat(line - 1) + ' '.repeat(column - 1) + 'new Error()';
  const [site] = sites(runInThisContext(code, { filename: file }));
  return inspect(site, file, null, line, column, false);
}

test('run_frame_collision', () => {
  const draw = 'render (preview/v2).draw';
  const first = named('a)b.mjs', draw);
  const second = named('preview/v2).draw (a)b.mjs', 'render');
  assert.deepEqual(first, second);
  assert.equal(first.toString(), 'render (preview/v2).draw (a)b.mjs:2:9)');

  const bare = anonymous('render (preview/v2).draw (https://example.org/start.mjs', 2, 9);
  const complete = named('https://example.org/start.mjs', draw);
  assert.equal(bare.toString(), 'render (preview/v2).draw (https://example.org/start.mjs:2:9');
  assert.deepEqual(complete, Buffer.concat([bare, Buffer.from(')')]));
});

async function child() {
  await Promise.resolve();
  throw new Error('after suspension');
}

test('run_async_collision', async () => {
  // A standalone expression avoids an inferred name on the awaiting function.
  const caller = '(async function (child) {\n        await child();\n})';
  for (const file of ['file:///project/main.mjs', 'https://example.org/start.mjs']) {
    const invoke = runInThisContext(caller, { filename: file });
    const error = await invoke(child).catch(reason => reason);
    assert.ok(error instanceof Error);
    assert.equal(error.message, 'after suspension');
    const [origin, site] = sites(error);
    assert.equal(origin?.getFunctionName(), 'child');
    const awaited = inspect(site, file, null, 2, 9, true);
    const literal = anonymous('async ' + file, site.getLineNumber(), site.getColumnNumber());
    assert.deepEqual(awaited, literal);
    assert.equal(awaited.toString(), `async ${file}:2:9`);

    const control = named(file, 'async');
    assert.equal(control.toString(), `async (${file}:2:9)`);
    assert.notDeepEqual(control, awaited);
  }
});

function firstFrame(invoke, expected) {
  const previous = Error.prepareStackTrace;
  const [site] = sites(invoke());
  assert.equal(Error.prepareStackTrace, previous);
  const fields = {
    type: site.getTypeName(),
    name: site.getFunctionName(),
    method: site.getMethodName(),
    topLevel: site.isToplevel(),
    file: site.getFileName(),
    line: site.getLineNumber(),
    column: site.getColumnNumber(),
  };
  assert.deepEqual(fields, { ...expected, line: 2, column: 9 });

  // Read a fresh Error with Node's normal formatter, keeping all indentation.
  const rendered = site.toString();
  const line = invoke().stack.split('\n')[1];
  console.log(JSON.stringify({ ...fields, rendered, line }));
  const bytes = Buffer.from(line);
  assert.deepEqual(bytes, Buffer.from(`    at ${rendered}`));
  return bytes;
}

const https = 'https://example.org/start.mjs';

function receiverFrame(file, method) {
  const type = 'render(preview/v2)';
  // A literal key gives V8 the constructor's debug name at parse time.
  const Receiver = { 'render(preview/v2)': class {} }[type];
  const receiver = new Receiver();
  assert.equal(receiver.constructor.name, type);
  receiver.draw = runInThisContext('(function draw() { return (\n        new Error()); })', {
    filename: file,
  });
  if (method !== 'draw') {
    // V8 looks up the function's own name before searching for an alias.
    receiver[method] = receiver.draw;
    delete receiver.draw;
  }
  return firstFrame(() => receiver[method](), {
    type, name: 'draw', method, topLevel: false, file,
  });
}

test('run_receiver_group', () => {
  for (const file of [https, 'a)b.mjs']) {
    const bytes = receiverFrame(file, 'draw');
    assert.deepEqual(bytes, Buffer.from(`    at render(preview/v2).draw (${file}:2:9)`));
  }
});

test('run_receiver_alias', () => {
  const alias = receiverFrame(https, 'draw[0]');
  assert.deepEqual(alias, Buffer.from(
    '    at render(preview/v2).draw [as draw[0]] (https://example.org/start.mjs:2:9)',
  ));

  const file = 'render(preview/v2).draw (https://example.org/start.mjs';
  const bare = firstFrame(() => runInThisContext('\n        new Error()', { filename: file }), {
    type: null, name: null, method: null, topLevel: true, file,
  });
  assert.deepEqual(bare, Buffer.from('    at render(preview/v2).draw (https://example.org/start.mjs:2:9'));
  assert.deepEqual(receiverFrame(https, 'draw'), Buffer.concat([bare, Buffer.from(')')]));
});
