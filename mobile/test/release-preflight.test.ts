import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { runPreflight, type PreflightOptions } from '../scripts/release-preflight.ts';

const MOBILE_DIR = resolve(fileURLToPath(new URL('..', import.meta.url)));
const require = createRequire(import.meta.url);
const { getConfig } = require('expo/config') as {
  getConfig: (root: string, opts?: { skipSDKVersionRequirement?: boolean }) => {
    exp: Record<string, any>;
    hasUnusedStaticConfig: boolean;
  };
};

const SYNTH_UUID = '11111111-2222-4333-8444-555555555555';
const SYNTH_TEAM = 'AB12CD34EF';
const SYNTH_RELAY = 'https://relay.globe-fixture.net';

function baseEnv(overrides: Record<string, string | undefined> = {}): Record<string, string | undefined> {
  return {
    EXPO_PUBLIC_GLOBE_RELAY: SYNTH_RELAY,
    EAS_PROJECT_ID: SYNTH_UUID,
    GLOBE_EXPO_OWNER: 'globe-fixture-org',
    GLOBE_APPLE_TEAM: SYNTH_TEAM,
    GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION: 'true',
    ...overrides,
  };
}

function withSyntheticProject(run: (dir: string) => void): void {
  const root = mkdtempSync(join(tmpdir(), 'globe-release-fixture-'));
  const dir = join(root, 'mobile');
  try {
    mkdirSync(dir);
    for (const file of ['app.json', 'app.config.ts', 'eas.json', '.easignore', 'package.json']) {
      cpSync(join(MOBILE_DIR, file), join(dir, file));
    }
    for (const folder of ['assets', 'plugins', 'modules']) {
      cpSync(join(MOBILE_DIR, folder), join(dir, folder), { recursive: true });
    }
    symlinkSync(join(MOBILE_DIR, 'node_modules'), join(dir, 'node_modules'), 'dir');
    mkdirSync(join(dir, 'src'), { recursive: true });
    run(dir);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

function codes(items: { code: string }[]): string[] {
  return items.map((item) => item.code);
}

test('preserves baseline app identity and derives GlobeAlerts extension config', () => {
  const prev = {
    owner: process.env.EXPO_OWNER,
    globeOwner: process.env.GLOBE_EXPO_OWNER,
    project: process.env.EAS_PROJECT_ID,
    globeProject: process.env.GLOBE_EAS_PROJECT_ID,
    team: process.env.GLOBE_APPLE_TEAM,
    iosBundle: process.env.GLOBE_IOS_BUNDLE_IDENTIFIER,
    androidPkg: process.env.GLOBE_ANDROID_PACKAGE,
  };
  delete process.env.EXPO_OWNER;
  delete process.env.GLOBE_EXPO_OWNER;
  delete process.env.EAS_PROJECT_ID;
  delete process.env.GLOBE_EAS_PROJECT_ID;
  delete process.env.GLOBE_APPLE_TEAM;
  delete process.env.GLOBE_IOS_BUNDLE_IDENTIFIER;
  delete process.env.GLOBE_ANDROID_PACKAGE;
  try {
    const { exp, hasUnusedStaticConfig } = getConfig(MOBILE_DIR, {
      skipSDKVersionRequirement: true,
    });
    assert.equal(hasUnusedStaticConfig, false);
    assert.equal(exp.name, 'Globe');
    assert.equal(exp.slug, 'globe');
    assert.equal(exp.scheme, 'globe');
    assert.equal(exp.version, '0.1.0');
    assert.equal(exp.ios.bundleIdentifier, 'dev.globe.mobile');
    assert.equal(exp.android.package, 'dev.globe.mobile');
    assert.equal(exp.android.allowBackup, false);
    assert.equal(exp.owner, undefined);
    assert.equal(exp.extra.eas.projectId, undefined);
    assert.deepEqual(exp.extra.eas.build.experimental.ios.appExtensions, [
      {
        targetName: 'GlobeAlerts',
        bundleIdentifier: 'dev.globe.mobile.alerts',
        entitlements: {
          'com.apple.security.application-groups': ['group.dev.globe.mobile.alerts'],
        },
      },
    ]);
  } finally {
    for (const [envKey, val] of [
      ['EXPO_OWNER', prev.owner],
      ['GLOBE_EXPO_OWNER', prev.globeOwner],
      ['EAS_PROJECT_ID', prev.project],
      ['GLOBE_EAS_PROJECT_ID', prev.globeProject],
      ['GLOBE_APPLE_TEAM', prev.team],
      ['GLOBE_IOS_BUNDLE_IDENTIFIER', prev.iosBundle],
      ['GLOBE_ANDROID_PACKAGE', prev.androidPkg],
    ] as const) {
      if (val === undefined) delete process.env[envKey];
      else process.env[envKey] = val;
    }
  }
});

test('production preflight passes on mobile with synthetic operator env', () => {
  const report = runPreflight({
    projectDir: MOBILE_DIR,
    profile: 'production',
    platform: 'all',
    env: baseEnv(),
    requireEasProject: true,
  });
  assert.equal(report.ok, true, JSON.stringify(report.errors));
  assert.equal(report.errors.length, 0);
  assert.equal(report.warnings.length, 0);
  assert.equal(report.resolved.relayAddress, SYNTH_RELAY);
  assert.equal(report.resolved.easProjectId, SYNTH_UUID);
  assert.equal(report.resolved.owner, 'globe-fixture-org');
  assert.equal(report.resolved.appleTeamId, SYNTH_TEAM);
});

test('operator bundle and package overrides update GlobeAlerts extension and app group', () => {
  withSyntheticProject((dir) => {
    const report = runPreflight({
      projectDir: dir,
      profile: 'production',
      platform: 'all',
      env: baseEnv({
        GLOBE_IOS_BUNDLE_IDENTIFIER: 'net.example-operator.globe',
        GLOBE_ANDROID_PACKAGE: 'net.example_operator.globe.android',
      }),
      requireEasProject: true,
    });
    assert.equal(report.ok, true, JSON.stringify(report.errors));
    assert.equal(report.resolved.iosBundleIdentifier, 'net.example-operator.globe');
    assert.equal(report.resolved.androidPackage, 'net.example_operator.globe.android');

    const { exp } = runAndGetConfig(dir, baseEnv({ GLOBE_IOS_BUNDLE_IDENTIFIER: 'net.example-operator.globe' }));
    assert.deepEqual(exp.extra.eas.build.experimental.ios.appExtensions, [
      {
        targetName: 'GlobeAlerts',
        bundleIdentifier: 'net.example-operator.globe.alerts',
        entitlements: {
          'com.apple.security.application-groups': ['group.net.example-operator.globe.alerts'],
        },
      },
    ]);
  });
});

function runAndGetConfig(dir: string, env: Record<string, string | undefined>) {
  const previous = new Map<string, string | undefined>();
  for (const [key, val] of Object.entries(env)) {
    previous.set(key, process.env[key]);
    if (val === undefined) delete process.env[key];
    else process.env[key] = val;
  }
  try {
    return getConfig(dir, { skipSDKVersionRequirement: true });
  } finally {
    for (const [key, val] of previous) {
      if (val === undefined) delete process.env[key];
      else process.env[key] = val;
    }
  }
}

test('relay validation enforces https public origin in preview and production, and allows localhost http in development', () => {
  const missingProd = runPreflight({
    projectDir: MOBILE_DIR,
    profile: 'production',
    platform: 'all',
    env: baseEnv({ EXPO_PUBLIC_GLOBE_RELAY: undefined }),
  });
  assert.equal(missingProd.ok, false);
  assert.ok(codes(missingProd.errors).includes('relay_missing'));

  const allowNoRelay = runPreflight({
    projectDir: MOBILE_DIR,
    profile: 'production',
    platform: 'all',
    env: baseEnv({ EXPO_PUBLIC_GLOBE_RELAY: undefined }),
    allowNoRelay: true,
  });
  assert.equal(allowNoRelay.ok, true, JSON.stringify(allowNoRelay.errors));
  assert.ok(codes(allowNoRelay.warnings).includes('relay_unset'));

  for (const badRelay of [
    'http://relay.globe-fixture.net',
    'https://relay.globe-fixture.net/api',
    'https://localhost:8797',
    'https://relay.example.com',
    'https://relay.globe-fixture.net:70000',
  ]) {
    const res = runPreflight({
      projectDir: MOBILE_DIR,
      profile: 'production',
      platform: 'all',
      env: baseEnv({ EXPO_PUBLIC_GLOBE_RELAY: badRelay }),
    });
    assert.equal(res.ok, false, `expected ${badRelay} to fail in production`);
  }

  const devLocal = runPreflight({
    projectDir: MOBILE_DIR,
    profile: 'development',
    platform: 'all',
    env: { EXPO_PUBLIC_GLOBE_RELAY: 'http://localhost:8797' },
  });
  assert.equal(devLocal.ok, true, JSON.stringify(devLocal.errors));
  assert.equal(devLocal.resolved.relayAddress, 'http://localhost:8797');

  const previewLocal = runPreflight({
    projectDir: MOBILE_DIR,
    profile: 'preview',
    platform: 'all',
    env: { EXPO_PUBLIC_GLOBE_RELAY: 'http://localhost:8797' },
  });
  assert.equal(previewLocal.ok, false);
  assert.ok(codes(previewLocal.errors).includes('relay_invalid'));
});

test('rejects invalid operator env overrides and missing EAS project ID when required', () => {
  const missingEas = runPreflight({
    projectDir: MOBILE_DIR,
    profile: 'production',
    platform: 'all',
    env: baseEnv({ EAS_PROJECT_ID: undefined }),
    requireEasProject: true,
  });
  assert.equal(missingEas.ok, false);
  assert.ok(codes(missingEas.errors).includes('eas_project_id_missing'));

  for (const override of [
    { GLOBE_APPLE_TEAM: 'bad-team' },
    { EAS_PROJECT_ID: 'not-a-uuid' },
    { GLOBE_ANDROID_VERSION_CODE: '0' },
    { GLOBE_ANDROID_VERSION_CODE: '2100000001' },
    { GLOBE_ANDROID_PACKAGE: 'net.bad-name.globe' },
    { GLOBE_ANDROID_PACKAGE: 'net.3bad.globe' },
    { GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION: 'maybe' },
  ]) {
    const res = runPreflight({
      projectDir: MOBILE_DIR,
      profile: 'production',
      platform: 'all',
      env: baseEnv(override),
    });
    assert.equal(res.ok, false);
    assert.ok(codes(res.errors).includes('expo_config_error'));
  }
});

test('a checkout requires the same exclusions at the Git root, including in linked worktrees', () => {
  withSyntheticProject((dir) => {
    const check = () => runPreflight({ projectDir: dir, profile: 'production', platform: 'all', env: baseEnv() });
    writeFileSync(join(dir, '..', '.git'), 'gitdir: elsewhere\n');
    assert.ok(codes(check().errors).includes('easignore_root'));
    const rootRules = join(dir, '..', '.easignore');
    cpSync(join(MOBILE_DIR, '..', '.easignore'), rootRules);
    assert.deepEqual(check().errors, []);
    writeFileSync(rootRules, '!/web/**\n', { flag: 'a' });
    assert.ok(codes(check().errors).includes('easignore_root'));
  });
});

test('both archive layouts keep native source, omit unrelated projects and exclude local credentials', () => {
  const included = [
    'app.config.ts', 'App.tsx', 'index.ts', 'package.json', 'pnpm-lock.yaml', 'src/client.ts',
    'modules/globe-android/android/src/main/AndroidManifest.xml', 'plugins/alerts/index.cjs',
  ];
  const excluded = [
    '.env.local', 'unknown.txt', 'credentials.json', 'test/example.ts', 'scripts/practice-host.ts',
    'android/local.properties', 'ios/Globe.xcodeproj', 'modules/globe-android/android/build/output',
    'src/private.key', 'plugins/alerts/.env', 'assets/signing.keystore', 'src/node_modules/lib/index.js',
  ];
  for (const prefix of ['', 'mobile/']) {
    const cwd = mkdtempSync(join(tmpdir(), 'globe-ignore-'));
    const env: NodeJS.ProcessEnv = {
      PATH: process.env.PATH,
      HOME: cwd,
      NODE_ENV: 'test',
      GIT_CONFIG_GLOBAL: '/dev/null',
      GIT_CONFIG_NOSYSTEM: '1',
    };
    try {
      execFileSync('git', ['init', '--quiet', '--template='], { cwd, env });
      cpSync(join(MOBILE_DIR, prefix ? '..' : '.', '.easignore'), join(cwd, '.gitignore'));
      const omit = excluded.map((path) => prefix + path);
      if (prefix) omit.push('crates/globe/src/main.rs', 'relay/src/index.ts', 'web/index.html', 'Cargo.toml');
      const input = [...included.map((path) => prefix + path), ...omit].join('\n') + '\n';
      const ignored = execFileSync('git', ['check-ignore', '--no-index', '--stdin'], { cwd, env, input, encoding: 'utf8' });
      assert.deepEqual(ignored.trim().split('\n'), omit);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  }
});

test('an unanchored Android ignore would drop the native module from the archive', () => {
  withSyntheticProject((dir) => {
    writeFileSync(join(dir, '.easignore'), 'android/\n', { flag: 'a' });
    const result = runPreflight({ projectDir: dir, profile: 'production', platform: 'all', env: baseEnv() });
    assert.ok(codes(result.errors).includes('easignore_native_module'));
  });
});

test('detects broken eas.json, missing .easignore rules, local versioning gaps, and dropped static config', () => {
  withSyntheticProject((dir) => {
    const easPath = join(dir, 'eas.json');
    const eas = JSON.parse(readFileSync(easPath, 'utf8'));
    eas.cli.appVersionSource = 'local';
    eas.build.development.developmentClient = true;
    eas.build.production.android.buildType = 'apk';
    eas.submit.production.ios = { ascAppId: '1234567890' };
    writeFileSync(easPath, JSON.stringify(eas, null, 2));

    writeFileSync(join(dir, '.easignore'), 'node_modules/\n');
    writeFileSync(
      join(dir, 'app.config.ts'),
      'export default () => ({ name: "Broken", slug: "broken", scheme: "broken", version: "0.1.0", ios: { bundleIdentifier: "dev.globe.mobile" }, android: { package: "dev.globe.mobile", allowBackup: true }, plugins: [] });\n',
    );

    const report = runPreflight({
      projectDir: dir,
      profile: 'production',
      platform: 'all',
      env: baseEnv(),
    });
    const errorCodes = codes(report.errors);
    assert.equal(report.ok, false);
    assert.ok(errorCodes.includes('production_android_type'));
    assert.ok(errorCodes.includes('placeholder_value'));
    assert.ok(errorCodes.includes('unused_static_config'));
    assert.ok(errorCodes.includes('ios_build_number_missing'));
    assert.ok(errorCodes.includes('android_version_code_missing'));
    assert.ok(errorCodes.includes('android_allow_backup'));
    assert.ok(errorCodes.includes('ios_alerts_extension_missing'));
    assert.ok(errorCodes.includes('easignore_incomplete'));

    const devReport = runPreflight({
      projectDir: dir,
      profile: 'development',
      platform: 'all',
      env: {},
    });
    assert.ok(codes(devReport.errors).includes('missing_dev_client'));
  });
});

test('CLI reports JSON status and exits cleanly under a disposable HOME', () => {
  const disposableHome = mkdtempSync(join(tmpdir(), 'globe-mobile-home-'));
  try {
    const out = execFileSync(
      process.execPath,
      ['scripts/release-preflight.ts', '--profile', 'production', '--platform', 'all', '--require-eas', '--json'],
      {
        cwd: MOBILE_DIR,
        env: {
          ...process.env,
          HOME: disposableHome,
          EXPO_PUBLIC_GLOBE_RELAY: SYNTH_RELAY,
          EAS_PROJECT_ID: SYNTH_UUID,
          GLOBE_APPLE_TEAM: SYNTH_TEAM,
          GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION: 'false',
        },
        encoding: 'utf8',
      },
    );
    const parsed = JSON.parse(out) as { ok: boolean; errors: unknown[] };
    assert.equal(parsed.ok, true);
    assert.equal(parsed.errors.length, 0);

    let failed = false;
    try {
      execFileSync(
        process.execPath,
        ['scripts/release-preflight.ts', '--profile', 'production', '--platform', 'all'],
        {
          cwd: MOBILE_DIR,
          env: {
            ...process.env,
            HOME: disposableHome,
            EXPO_PUBLIC_GLOBE_RELAY: undefined,
            EAS_PROJECT_ID: undefined,
          },
          stdio: 'pipe',
        },
      );
    } catch (error) {
      failed = true;
      assert.equal((error as { status?: number }).status, 1);
    }
    assert.equal(failed, true);
  } finally {
    rmSync(disposableHome, { recursive: true, force: true });
  }
});

test('PreflightOptions type keeps strict profile and platform values', () => {
  const opts: PreflightOptions = {
    projectDir: MOBILE_DIR,
    profile: 'preview',
    platform: 'ios',
    env: {},
  };
  assert.equal(opts.profile, 'preview');
});
