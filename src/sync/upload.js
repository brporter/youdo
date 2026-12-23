import { httpStatus } from '../http.js';
const encoder = new TextEncoder();
const partSize = 1_048_576;

export function partCount(payload) {
  return Math.ceil(encoder.encode(payload).length / partSize);
}

async function hash(bytes) {
  return new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
    .reduce((text, byte) => text + byte.toString(16).padStart(2, '0'), '');
}

export async function upload(request, action, saveUpload) {
  const { frozen } = action;
  const plan = frozen.upload;
  const bytes = encoder.encode(plan.payload);
  const parts = [];
  for (let index = 0; index < plan.parts.length; index++) {
    const body = bytes.subarray(index * partSize, (index + 1) * partSize);
    parts.push({ index, bytes: body.length, sha256: await hash(body) });
  }
  const source = JSON.parse(plan.payload);
  const counts = { groups: 0, lists: 0, tasks: 0 };
  if (source.records) { for (const record of source.records) counts[record.kind + 's']++; }
  else { for (const collection of Object.keys(counts)) counts[collection] = source[collection]?.length ?? 0; }
  const headers = (key, type = 'application/json') => ({
    'Idempotency-Key': key, 'X-YouDo-Generation': action.generation, 'Content-Type': type,
  });
  const commit = async id => (await request('/uploads/' + id + '/commit',
    { method: 'POST', headers: headers(plan.commit), body: '{}' })).value;
  // Check a known upload's final receipt before replaying staging writes which may have been removed.
  if (frozen.uploadId) {
    try { return await commit(frozen.uploadId); }
    catch (error) {
      if (error.status !== httpStatus.conflict || error.code !== 'structural_conflict') { throw error; }
    }
  }
  const start = await request('/uploads', { method: 'POST', headers: headers(plan.start),
    body: JSON.stringify({ operation: plan.operation, transferId: plan.transferId,
      expectedHead: frozen.through, bytes: bytes.length, parts, counts }) });
  const id = start.value.uploadId;
  if (typeof id !== 'string' || !/^[0-9a-f-]{36}$/i.test(id)) { throw new Error('Invalid upload ID'); }
  for (const part of parts) {
    const content = bytes.subarray(part.index * partSize, part.index * partSize + part.bytes);
    await request('/uploads/' + id + '/parts/' + part.index, {
      method: 'PUT', headers: headers(plan.parts[part.index], 'application/octet-stream'), body: content,
    });
  }
  await saveUpload(id);
  return commit(id);
}
