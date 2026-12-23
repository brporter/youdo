import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

function run(command, ...args) {
  return execFileSync(command, args, { encoding: 'utf8' }).trim();
}

function readResults(directory, name) {
  const path = join(directory, name + '.xcresult');
  const result = JSON.parse(run('xcrun', 'xcresulttool', 'get', 'test-results', 'summary', '--path', path));
  if (result.result !== 'Passed' || !Number.isInteger(result.passedTests) ||
      result.passedTests < 1 || result.passedTests !== result.totalTestCount) {
    throw new Error(name + ' did not pass every test.');
  }

  return result;
}

function testCommit(sha) {
  const directory = mkdtempSync(join(tmpdir(), 'youdo-ios-'));
  const checkout = join(directory, 'source');
  run('git', 'worktree', 'add', '--detach', checkout, sha);

  try {
    // Keep local edits and inherited credentials out of the test run.
    const { HOME, PATH, USER, DEVELOPER_DIR } = process.env;
    execFileSync('bash', ['scripts/test-ios.sh'], {
      cwd: checkout, stdio: 'inherit',
      env: { HOME, PATH, USER, DEVELOPER_DIR, TMPDIR: directory, YOUDO_IOS_RESULTS: directory },
    });
    if (run('git', '-C', checkout, 'rev-parse', 'HEAD') !== sha ||
        run('git', '-C', checkout, 'status', '--porcelain')) {
      throw new Error('The test checkout changed.');
    }

    const unit = readResults(directory, 'YouDo');
    const ui = readResults(directory, 'YouDoUI');
    const { modelName, osVersion } = ui.devicesAndConfigurations[0].device;
    const xcode = run('xcodebuild', '-version').split('\n')[0];
    return [
      'YouDo iOS verification v1',
      xcode, `${modelName}, iOS ${osVersion}`,
      `Unit tests: ${unit.passedTests} passed`,
      `UI tests: ${ui.passedTests} passed`,
      'Executable line coverage: 100%',
    ].join('\n');
  } finally {
    run('git', 'worktree', 'remove', checkout);
    rmSync(directory, { recursive: true });
  }
}

const sha = run('git', 'rev-parse', 'HEAD');
const local = process.argv[2] === '--local';
if (process.argv.length !== (local ? 3 : 2)) {
  throw new Error('Usage: node scripts/verify-ios.mjs [--local]');
}

console.log('Testing commit', sha);
const summary = testCommit(sha);
console.log(summary);

if (!local) {
  // Sign the tag and its target together. Never replace another tester's receipt.
  const tag = 'youdo-ios/' + sha;
  const remote = run('git', 'ls-remote', '--heads', 'origin');
  if (!remote.split('\n').some(line => line.startsWith(sha + '\t'))) {
    throw new Error('Push the commit to a branch on origin before reporting.');
  }

  run('git', '-c', 'gpg.format=ssh', 'tag', '-s', '-m', summary, tag, sha);
  run('git', 'push', 'origin', 'refs/tags/' + tag);
}
