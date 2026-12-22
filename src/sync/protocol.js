import { httpStatus } from '../http.js';
import { browserOp, requestId, siteFetch } from '../telemetry.js';
import { appPath } from '../app-path.js';

const entityKinds = ['group', 'list', 'task'];
const maxCounter = 9223372036854775807n;
const uuidPattern = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const tokenPattern = /^[A-Za-z0-9_-]{1,512}$/;
const idPattern = /^[A-Za-z0-9_-]{1,80}$/;

export function counter(value, kind = 'version') {
  if (typeof value !== 'string' || !/^(0|-?[1-9]\d{0,18})$/.test(value)) { throw new Error('Invalid sync counter'); }
  const number = BigInt(value);
  if (number < (kind === 'position' ? -maxCounter - 1n : 0n) || number > maxCounter) { throw new Error('Invalid sync counter'); }
  return number;
}

const some = (value, pattern) => typeof value === 'string' && pattern.test(value);
const recordId = value => some(value, idPattern);
const uuid = value => some(value, uuidPattern);

function validChange(change) {
  if (!entityKinds.includes(change?.kind) || !recordId(change.id) || typeof change.deleted !== 'boolean') { return false; }
  counter(change.version);
  if (change.deleted) { return change.value === undefined && change.position === undefined; }
  counter(change.position, 'position');
  return change.value?.id === change.id && !Array.isArray(change.value);
}

function validMetadata(value) {
  counter(value?.version);
  if (value.kind === 'order') {
    return (value.scopeId === '' || recordId(value.scopeId)) && (
      value.collection === 'tasks' ? ['open', 'done'].includes(value.section)
        : ['groups', 'lists'].includes(value.collection) && value.section === 'all');
  }
  if (value.kind === 'content') { return recordId(value.listId); }
  return value.kind === 'listInfo' && recordId(value.id) && typeof value.name === 'string'
    && ['manual', 'date', 'priority', 'title'].includes(value.sort);
}

export function readPage(value, shareId, previous = null) {
  const scope = value?.scope;
  if (!scope || (shareId ? scope.type !== 'share' || scope.shareId !== shareId : scope.type !== 'personal')
    || !uuid(value.generation) || !uuid(value.readId) || !['snapshot', 'changes'].includes(value.mode)
    || value.pageIndex !== (previous ? previous.pageIndex + 1 : 0)
    || (previous && ['generation', 'readId', 'mode', 'through'].some(key => previous[key] !== value[key]))
    || !Array.isArray(value.changes) || !value.changes.every(validChange)
    || !Array.isArray(value.metadata) || !value.metadata.every(validMetadata)
    || (value.nextPage === null ? !some(value.cursor, tokenPattern)
      : value.cursor !== null || !some(value.nextPage, tokenPattern))) { throw new Error('Invalid sync page'); }
  const through = counter(value.through);
  if (value.changes.some(item => counter(item.version) > through || (value.mode === 'snapshot' && item.deleted))
    || value.metadata.some(item => counter(item.version) > through)) { throw new Error('Invalid sync boundary'); }
  return value;
}

export function readReceipt(value, mutationId) {
  if (value?.mutationId !== mutationId || !Array.isArray(value.affected)
    || !value.affected.every(item => entityKinds.includes(item?.kind) && recordId(item.id)
      && typeof item.deleted === 'boolean' && counter(item.version) >= 0n)
    || (value.moreAffected && (!Number.isSafeInteger(value.affectedCount) || value.affectedCount < value.affected.length))) {
    throw new Error('Invalid sync receipt');
  }
  counter(value.committedThrough);
  return value;
}

export class SyncError extends Error {
  constructor(status, code, retryAfter, id) {
    super(code ?? 'request_failed');
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
    this.requestId = id;
  }
}

export function transport(accountId, shareId, signal) {
  const scope = shareId ? '/shares/' + encodeURIComponent(shareId) : '';
  return async function request(path, { method = 'GET', headers = {}, body } = {}) {
    const operation = path === '/uploads' || path.startsWith('/uploads/') ? browserOp.SYNC_UPLOAD
      : method === 'GET' ? browserOp.SYNC_READ : browserOp.SYNC_WRITE;
    const response = await siteFetch(operation, appPath('/api/v2' + scope + path), {
      method, body, redirect: 'error', cache: 'no-store', credentials: 'same-origin',
      headers: { 'X-YouDo-Account': accountId, ...headers },
      signal: AbortSignal.any([signal, AbortSignal.timeout(30_000)]),
    });
    if (response.status === httpStatus.notModified) { return { response }; }
    if (!response.ok) {
      const payload = await response.json().catch(() => null);
      const header = response.headers.get('Retry-After');
      const delay = /^\d+$/.test(header ?? '') ? Number(header) * 1000 : Date.parse(header) - Date.now();
      throw new SyncError(response.status, payload?.error?.code, delay, requestId(response));
    }
    return { response, value: await response.json() };
  };
}
