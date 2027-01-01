import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { checkRequest, prepareSubmit, verifyBuild, type ExpectedBuild } from './release-distribution.ts';
import { runPreflight, type PreflightOptions } from './release-preflight.ts';

const MOBILE_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const REPO_DIR = resolve(MOBILE_DIR, '..');
const PREFLIGHT = join(MOBILE_DIR, 'scripts', 'release-preflight.ts');
const DISTRIBUTION = join(MOBILE_DIR, 'scripts', 'release-distribution.ts');

// Made-up values in the shapes EAS and Apple use. None belongs to a real account.
const PROJECT = '0f1e2d3c-4b5a-4968-8776-655443322110';
const BUILD = '9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d';
const COMMIT = '3c0ffee3c0ffee3c0ffee3c0ffee3c0ffee3c0ff';
const TEAM = 'Q9W8E7R6T5';
const ASC_APP_ID = '6739512048';

const ENV = {
  EXPO_PUBLIC_GLOBE_RELAY: 'https://relay.globe-fixture.net',
  EAS_PROJECT_ID: PROJECT,
  GLOBE_APPLE_TEAM: TEAM,
  GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION: 'true',
};

function preflight(options: Partial<PreflightOptions> & Pick<PreflightOptions, 'projectDir'>) {
  return runPreflight({ profile: 'production', platform: 'all', env: ENV, ...options });
}

function codes(items: { code: string }[]): string[] {
  return items.map((item) => item.code);
}

/** The test's environment without Git, Expo or release settings, and with no user Git config. */
function isolatedEnv(extra: Record<string, string>): NodeJS.ProcessEnv {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (/^(GIT_|GLOBE_|EAS_|EXPO_)/.test(key)) delete env[key];
  }
  return Object.assign(env, { GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' }, extra);
}

/** A disposable Git repository holding the tracked phone project as it is now. */
function withCheckout(run: (mobile: string, git: (...args: string[]) => string) => void): void {
  const root = mkdtempSync(join(tmpdir(), 'globe-release-checkout-'));
  const env = isolatedEnv({
    HOME: root,
    GIT_AUTHOR_NAME: 'Fixture',
    GIT_AUTHOR_EMAIL: 'fixture@globe.invalid',
    GIT_COMMITTER_NAME: 'Fixture',
    GIT_COMMITTER_EMAIL: 'fixture@globe.invalid',
  });
  const repo = join(root, 'repo');
  const git = (...args: string[]) => execFileSync('git', args, { cwd: repo, env, encoding: 'utf8' });
  try {
    mkdirSync(repo);
    const tracked = execFileSync('git', ['ls-files', '-z', '--', 'mobile', '.easignore'], {
      cwd: REPO_DIR,
      encoding: 'utf8',
    })
      .split('\0')
      .filter((path) => path && existsSync(join(REPO_DIR, path)));
    for (const path of [...tracked, 'mobile/scripts/release-distribution.ts']) {
      mkdirSync(dirname(join(repo, path)), { recursive: true });
      cpSync(join(REPO_DIR, path), join(repo, path));
    }
    git('init', '--quiet', '--template=');
    mkdirSync(join(repo, '.git', 'info'), { recursive: true });
    writeFileSync(join(repo, '.git', 'info', 'exclude'), 'node_modules\n');
    symlinkSync(join(MOBILE_DIR, 'node_modules'), join(repo, 'mobile', 'node_modules'), 'dir');
    git('add', '-A');
    git('commit', '--quiet', '-m', 'fixture');
    run(join(repo, 'mobile'), git);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

function runScript(script: string, args: string[], env: Record<string, string> = {}) {
  const home = mkdtempSync(join(tmpdir(), 'globe-release-home-'));
  try {
    const result = spawnSync(process.execPath, [script, ...args], {
      env: isolatedEnv({ HOME: home, ...env }),
      encoding: 'utf8',
    });
    return { status: result.status, stdout: result.stdout, stderr: result.stderr };
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}

function archiveReport(mobile: string) {
  const out = runScript(PREFLIGHT, ['--project-dir', mobile, '--archive', '--json'], ENV);
  return JSON.parse(out.stdout) as {
    ok: boolean;
    errors: { code: string; message: string }[];
    resolved: { archiveFiles?: string[] };
  };
}

function editJson(path: string, edit: (data: any) => void): void {
  const data = JSON.parse(readFileSync(path, 'utf8'));
  edit(data);
  writeFileSync(path, `${JSON.stringify(data, null, 2)}\n`);
}

test('the committed archive holds the phone build inputs and nothing else', () => {
  withCheckout((mobile) => {
    const report = archiveReport(mobile);
    assert.equal(report.ok, true, JSON.stringify(report.errors));
    const files = report.resolved.archiveFiles ?? [];
    for (const input of ['App.tsx', 'app.config.ts', 'eas.json', 'pnpm-lock.yaml', 'plugins/alerts/index.cjs']) {
      assert.ok(files.includes(input), input);
    }
    assert.ok(files.some((path) => path.startsWith('modules/globe-android/android/src/')));
    assert.ok(files.some((path) => path.startsWith('src/')));
    assert.equal(files.filter((path) => /^(test|scripts)\/|^README\.md$|^\.easignore$/.test(path)).length, 0);
  });
});

test('the archive check refuses changes EAS would not upload and rules that leak files', () => {
  withCheckout((mobile, git) => {
    writeFileSync(join(mobile, 'src', 'unsaved.ts'), 'export {};\n');
    assert.ok(codes(archiveReport(mobile).errors).includes('archive_dirty'));
    rmSync(join(mobile, 'src', 'unsaved.ts'));

    editJson(join(mobile, 'eas.json'), (eas) => {
      eas.cli.requireCommit = false;
    });
    git('commit', '--quiet', '-am', 'no commit rule');
    assert.ok(codes(archiveReport(mobile).errors).includes('archive_require_commit'));
    git('revert', '--quiet', '--no-edit', 'HEAD');

    const root = dirname(mobile);
    const rules = readFileSync(join(root, '.easignore'), 'utf8');
    mkdirSync(join(root, 'relay'));
    writeFileSync(join(root, 'relay', 'worker.ts'), 'export {};\n');
    writeFileSync(join(mobile, 'assets', 'AuthKey_FIXTURE.p8'), 'not a key\n');
    writeFileSync(
      join(root, '.easignore'),
      `${rules.replace(/^\*\.p8\n/m, '').replace(/^\.git\n/m, '')}!/relay\n!/relay/**\n!/mobile/test\n!/mobile/test/**\n`,
    );
    // mobile/.gitignore keeps key files out of Git too. Force one in to test the archive rules alone.
    git('add', '-A');
    git('add', '--force', 'mobile/assets/AuthKey_FIXTURE.p8');
    git('commit', '--quiet', '-m', 'leaky rules');
    const leaky = codes(archiveReport(mobile).errors);
    for (const code of ['archive_outside_project', 'archive_secret', 'archive_unexpected', 'archive_git_history']) {
      assert.ok(leaky.includes(code), `${code} in ${leaky.join(', ')}`);
    }

    writeFileSync(join(root, '.easignore'), `${rules}/mobile/modules\n`);
    git('commit', '--quiet', '-am', 'drops the native module');
    assert.ok(codes(archiveReport(mobile).errors).includes('archive_missing_input'));
  });
});

test('outside Git the archive check stops instead of guessing', () => {
  const dir = mkdtempSync(join(tmpdir(), 'globe-release-nogit-'));
  try {
    for (const file of ['app.json', 'app.config.ts', 'eas.json', '.easignore', 'package.json']) {
      cpSync(join(MOBILE_DIR, file), join(dir, file));
    }
    symlinkSync(join(MOBILE_DIR, 'node_modules'), join(dir, 'node_modules'), 'dir');
    const out = runScript(PREFLIGHT, ['--project-dir', dir, '--archive', '--json'], ENV);
    assert.equal(out.status, 1);
    assert.ok(codes(JSON.parse(out.stdout).errors).includes('archive_no_git'));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('profiles resolve through extends and platform sections as EAS resolves them', () => {
  withCheckout((mobile) => {
    const easPath = join(mobile, 'eas.json');
    editJson(easPath, (eas) => {
      const { production } = eas.build;
      eas.build.store = { distribution: 'store', environment: 'production', autoIncrement: true };
      eas.build.production = { extends: 'store', ios: production.ios, android: production.android };
    });
    assert.deepEqual(preflight({ projectDir: mobile }).errors, []);

    editJson(easPath, (eas) => {
      eas.build.production.ios.simulator = true;
      eas.build.production.android.autoIncrement = false;
    });
    const ios = codes(preflight({ projectDir: mobile, platform: 'ios' }).errors);
    const android = codes(preflight({ projectDir: mobile, platform: 'android' }).errors);
    assert.ok(ios.includes('production_store_binary'));
    assert.ok(!ios.includes('production_auto_increment'));
    assert.ok(android.includes('production_auto_increment'));
    assert.ok(!android.includes('production_store_binary'));

    editJson(easPath, (eas) => {
      eas.build.store.extends = 'production';
    });
    assert.ok(codes(preflight({ projectDir: mobile }).errors).includes('eas_profile_missing'));
  });
});

test('remote build numbers refuse local overrides that EAS would ignore', () => {
  const report = preflight({ projectDir: MOBILE_DIR, platform: 'ios', env: { ...ENV, GLOBE_IOS_BUILD_NUMBER: '42' } });
  assert.deepEqual(codes(report.errors), ['version_override_ignored']);
  const android = preflight({ projectDir: MOBILE_DIR, platform: 'android', env: { ...ENV, GLOBE_IOS_BUILD_NUMBER: '42' } });
  assert.deepEqual(android.errors, []);
});

test('the expected identity and version must be what the config resolves to', () => {
  const ios = preflight({ projectDir: MOBILE_DIR, platform: 'ios', expectIdentity: 'dev.globe.mobile', expectVersion: '0.1.0' });
  assert.deepEqual(ios.errors, []);
  const moved = preflight({
    projectDir: MOBILE_DIR,
    platform: 'android',
    env: { ...ENV, GLOBE_ANDROID_PACKAGE: 'net.fixture.globe' },
    expectIdentity: 'dev.globe.mobile',
    expectVersion: '0.2.0',
  });
  assert.deepEqual(codes(moved.errors).sort(), ['identity_mismatch', 'version_mismatch']);
  const both = preflight({ projectDir: MOBILE_DIR, expectIdentity: 'dev.globe.mobile' });
  assert.deepEqual(codes(both.errors), ['expect_identity_platform']);
});

test('submit profiles send Android uploads as drafts and need a real App Store Connect app', () => {
  assert.deepEqual(preflight({ projectDir: MOBILE_DIR, platform: 'android', submit: true }).errors, []);
  assert.deepEqual(codes(preflight({ projectDir: MOBILE_DIR, platform: 'ios', submit: true }).errors), [
    'submit_asc_app_id',
  ]);
  assert.deepEqual(codes(preflight({ projectDir: MOBILE_DIR, profile: 'preview', platform: 'android', submit: true }).errors), [
    'submit_requires_store',
  ]);

  withCheckout((mobile) => {
    const easPath = join(mobile, 'eas.json');
    editJson(easPath, (eas) => {
      eas.submit.play = { android: { track: 'internal', releaseStatus: 'draft' } };
      eas.submit.production = { extends: 'play', android: { applicationId: 'dev.globe.mobile' } };
    });
    assert.deepEqual(preflight({ projectDir: mobile, platform: 'android', submit: true }).errors, []);

    editJson(easPath, (eas) => {
      delete eas.submit.play.android.releaseStatus;
      eas.submit.production.android.applicationId = 'net.fixture.other';
      eas.submit.production.ios = { ascAppId: ASC_APP_ID, appleTeamId: 'Z1X2C3V4B5' };
    });
    const mismatched = preflight({ projectDir: mobile, submit: true }).errors;
    assert.deepEqual(codes(mismatched).sort(), [
      'submit_android_release_status',
      'submit_identity_mismatch',
      'submit_identity_mismatch',
    ]);
    assert.match(mismatched.map((item) => item.message).join('\n'), /applicationId[\s\S]*appleTeamId/);
  });
});

test('prepare-submit writes only a checked App Store Connect app ID and otherwise leaves eas.json alone', () => {
  withCheckout((mobile) => {
    const easPath = join(mobile, 'eas.json');
    const original = readFileSync(easPath, 'utf8');
    const prepare = (ascAppId: string | undefined, checkOnly: boolean) =>
      codes(prepareSubmit({ projectDir: mobile, platform: 'ios', ascAppId, checkOnly, env: ENV }));

    assert.deepEqual(prepare(ASC_APP_ID, true), []);
    assert.equal(readFileSync(easPath, 'utf8'), original);

    for (const bad of [undefined, '', '12ab', '1234567890']) {
      assert.notDeepEqual(prepare(bad, false), [], String(bad));
      assert.equal(readFileSync(easPath, 'utf8'), original);
    }

    assert.deepEqual(prepare(ASC_APP_ID, false), []);
    assert.equal(JSON.parse(readFileSync(easPath, 'utf8')).submit.production.ios.ascAppId, ASC_APP_ID);
    assert.deepEqual(JSON.parse(readFileSync(easPath, 'utf8')).submit.production.android, {
      track: 'internal',
      releaseStatus: 'draft',
    });
    assert.deepEqual(prepare('6739512049', false), ['submit_asc_app_id']);

    writeFileSync(easPath, original);
    assert.deepEqual(codes(prepareSubmit({ projectDir: mobile, platform: 'android', checkOnly: false, env: ENV })), []);
    assert.equal(readFileSync(easPath, 'utf8'), original);
  });
});

const EXPECTED: ExpectedBuild = {
  platform: 'android',
  identity: 'dev.globe.mobile',
  version: '0.1.0',
  commit: COMMIT,
  projectId: PROJECT,
  owner: 'globe-fixture-org',
};

function storeBuild(overrides: Record<string, unknown> = {}) {
  return {
    id: BUILD,
    status: 'FINISHED',
    platform: 'ANDROID',
    error: null,
    artifacts: { buildUrl: `https://expo.dev/artifacts/eas/${BUILD}.aab` },
    app: { id: PROJECT, slug: 'globe', ownerAccount: { name: 'globe-fixture-org' } },
    distribution: 'STORE',
    buildProfile: 'production',
    appIdentifier: 'dev.globe.mobile',
    appVersion: '0.1.0',
    appBuildVersion: '17',
    gitCommitHash: COMMIT,
    isForIosSimulator: false,
    ...overrides,
  };
}

test('only the one finished store build from the checked commit is handed to submit', () => {
  assert.deepEqual(verifyBuild([storeBuild()], EXPECTED), { buildId: BUILD, problems: [] });
  assert.equal(verifyBuild(storeBuild(), EXPECTED).buildId, BUILD);
  const ios = storeBuild({
    platform: 'IOS',
    appBuildVersion: '1.0.3',
    artifacts: { buildUrl: `https://expo.dev/artifacts/eas/${BUILD}.ipa` },
  });
  assert.equal(verifyBuild(ios, { ...EXPECTED, platform: 'ios' }).buildId, BUILD);

  const refused: [string, unknown][] = [
    ['two builds', [storeBuild(), storeBuild()]],
    ['no builds', []],
    ['preview profile', storeBuild({ buildProfile: 'preview', distribution: 'INTERNAL' })],
    ['still running', storeBuild({ status: 'IN_PROGRESS' })],
    ['errored', storeBuild({ status: 'ERRORED', error: { message: 'Gradle failed' } })],
    ['other app', storeBuild({ appIdentifier: 'net.fixture.other' })],
    ['other commit', storeBuild({ gitCommitHash: COMMIT.replace(/^3/, '4') })],
    ['other version', storeBuild({ appVersion: '0.1.1' })],
    ['other project', storeBuild({ app: { id: BUILD, ownerAccount: { name: 'globe-fixture-org' } } })],
    ['other owner', storeBuild({ app: { id: PROJECT, ownerAccount: { name: 'someone-else' } } })],
    ['APK', storeBuild({ artifacts: { buildUrl: `https://expo.dev/artifacts/eas/${BUILD}.apk` } })],
    ['plain http', storeBuild({ artifacts: { buildUrl: `http://expo.dev/artifacts/eas/${BUILD}.aab` } })],
    ['version code too high', storeBuild({ appBuildVersion: '2100000001' })],
    ['simulator', storeBuild({ platform: 'IOS', isForIosSimulator: true })],
  ];
  for (const [label, output] of refused) {
    const result = verifyBuild(output, EXPECTED);
    assert.equal(result.buildId, undefined, label);
    assert.ok(result.problems.length > 0, label);
  }
});

test('a release request names one platform, a valid identity and version, and a release ref', () => {
  const request = {
    platform: 'ios',
    action: 'build-and-submit',
    identity: 'dev.globe.mobile',
    version: '0.1.0',
    buildId: '',
    ref: 'refs/heads/main',
    defaultBranch: 'main',
  };
  assert.deepEqual(checkRequest(request), []);
  assert.deepEqual(checkRequest({ ...request, ref: 'refs/tags/mobile-v0.1.0' }), []);
  assert.deepEqual(checkRequest({ ...request, action: 'submit-existing', buildId: BUILD }), []);

  for (const change of [
    { platform: 'all' },
    { action: 'submit' },
    { identity: 'globe' },
    { platform: 'android', identity: 'dev.globe.1mobile' },
    { version: 'v0.1' },
    { buildId: BUILD },
    { action: 'submit-existing' },
    { ref: 'refs/heads/feature' },
    { ref: 'refs/pull/7/merge' },
    { defaultBranch: '' },
  ]) {
    assert.equal(checkRequest({ ...request, ...change }).length, 1, JSON.stringify(change));
  }
});

test('the distribution CLI prints only the verified build ID and fails closed', () => {
  const dir = mkdtempSync(join(tmpdir(), 'globe-release-build-'));
  try {
    const good = join(dir, 'good.json');
    const bad = join(dir, 'bad.json');
    writeFileSync(good, JSON.stringify([storeBuild()]));
    writeFileSync(bad, JSON.stringify([storeBuild({ distribution: 'INTERNAL' })]));
    const args = (file: string) => [
      'verify-build',
      '--platform', 'android',
      '--build-json', file,
      '--identity', 'dev.globe.mobile',
      '--version', '0.1.0',
      '--commit', COMMIT,
      '--project', PROJECT,
    ];
    const ok = runScript(DISTRIBUTION, args(good));
    assert.equal(ok.status, 0, ok.stderr);
    assert.equal(ok.stdout, `${BUILD}\n`);

    const different = runScript(DISTRIBUTION, [...args(good), '--build-id', PROJECT]);
    assert.equal(different.status, 1);
    assert.equal(different.stdout, '');
    assert.match(different.stderr, /requested build/);
    assert.equal(runScript(DISTRIBUTION, [...args(good), '--build-id', BUILD]).stdout, ok.stdout);

    const refused = runScript(DISTRIBUTION, args(bad));
    assert.equal(refused.status, 1);
    assert.equal(refused.stdout, '');
    assert.match(refused.stderr, /distribution/);

    assert.equal(runScript(DISTRIBUTION, [...args(good).slice(0, -2), '--project', 'fixture']).status, 2);
    assert.equal(runScript(DISTRIBUTION, ['submit', '--platform', 'ios']).status, 2);
    const request = runScript(DISTRIBUTION, [
      'request', '--platform', 'all', '--action', 'build', '--identity', 'dev.globe.mobile',
      '--version', '0.1.0', '--ref', 'refs/heads/main', '--default-branch', 'main',
    ]);
    assert.equal(request.status, 1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the store workflow starts only by hand, scopes the token to EAS steps and submits only the verified build', () => {
  const workflow = readFileSync(join(REPO_DIR, '.github', 'workflows', 'mobile-distribution.yml'), 'utf8');
  const triggers = /^on:\n((?: {2}.*\n|\n)*)/m.exec(workflow)?.[1] ?? '';
  assert.deepEqual(triggers.match(/^ {2}\S+:/gm), ['  workflow_dispatch:']);
  assert.match(workflow, /^ {4}environment: mobile-store-\$\{\{ inputs\.platform \}\}$/m);

  const secrets = workflow.split('\n').filter((line) => line.includes('secrets.'));
  assert.ok(secrets.length > 0);
  for (const line of secrets) assert.equal(line, '          EXPO_TOKEN: ${{ secrets.EXPO_TOKEN }}');

  const steps = workflow.split(/\n(?= {6}- )/);
  const submits = steps.filter((step) => /"\$EAS_CLI" submit/.test(step));
  assert.equal(submits.length, 1);
  assert.match(submits[0] ?? '', /if: inputs\.action != 'build'/);
  assert.match(submits[0] ?? '', /--id "\$VERIFIED_BUILD"/);
  assert.match(submits[0] ?? '', /VERIFIED_BUILD: \$\{\{ steps\.verified\.outputs\.build_id \}\}/);

  const pinned = /EAS_CLI: eas-cli@(\d+\.\d+\.\d+)/.exec(workflow)?.[1];
  const floor = JSON.parse(readFileSync(join(MOBILE_DIR, 'eas.json'), 'utf8')).cli.version;
  assert.equal(floor, `>= ${pinned}`);
});
