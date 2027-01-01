// Gates for a store release of the phone app. The manual workflow in
// .github/workflows/mobile-distribution.yml runs these around `eas build` and
// `eas submit`, and docs/mobile-release.md runs the same steps by hand.
//
//   request         checks what the operator asked for before anything runs
//   verify-build    checks the JSON of one EAS build against what was asked for
//   prepare-submit  writes the App Store Connect app ID and checks the submit profile

import { readFileSync, renameSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  ANDROID_ID_PATTERN,
  isMainModule,
  REVERSE_DNS_PATTERN,
  runPreflight,
  SEMVER_PATTERN,
  UUID_PATTERN,
  type Platform,
  type PreflightFinding,
} from './release-preflight.ts';

export type Action = 'build' | 'build-and-submit' | 'submit-existing';

export type ReleaseRequest = {
  platform: string;
  action: string;
  identity: string;
  version: string;
  buildId: string;
  ref: string;
  defaultBranch: string;
};

export type ExpectedBuild = {
  platform: Platform;
  identity: string;
  version: string;
  commit: string;
  projectId: string;
  owner?: string;
};

type JsonRecord = Record<string, unknown>;

const ACTIONS: readonly Action[] = ['build', 'build-and-submit', 'submit-existing'];
const COMMIT_PATTERN = /^[0-9a-f]{40}$/;
const ASC_APP_ID_PATTERN = /^\d{1,30}$/;
// Google Play's ceiling for versionCode.
const MAX_VERSION_CODE = 2_100_000_000;
const ARTIFACT_EXTENSION: Record<Platform, string> = { ios: '.ipa', android: '.aab' };
const SUBMIT_CODES = /^(submit_|placeholder_value$|eas_json_invalid$|expo_config_error$)/;

function asRecord(value: unknown): JsonRecord | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as JsonRecord) : null;
}

function isPlatform(value: string): value is Platform {
  return value === 'ios' || value === 'android';
}

function identityProblem(platform: Platform, identity: string): string | undefined {
  const valid = platform === 'ios' ? REVERSE_DNS_PATTERN.test(identity) : ANDROID_ID_PATTERN.test(identity);
  if (valid) return undefined;
  return platform === 'ios'
    ? `"${identity}" is not an iOS bundle ID.`
    : `"${identity}" is not an Android application ID.`;
}

/** What is wrong with a release request. Empty when it may go ahead. */
export function checkRequest(request: ReleaseRequest): string[] {
  const problems: string[] = [];
  if (!isPlatform(request.platform)) {
    problems.push(`Platform "${request.platform}" must be ios or android. Each store release is its own run.`);
  } else {
    const identity = identityProblem(request.platform, request.identity);
    if (identity) problems.push(identity);
  }
  if (!ACTIONS.includes(request.action as Action)) {
    problems.push(`Action "${request.action}" must be one of ${ACTIONS.join(', ')}.`);
  }
  if (!SEMVER_PATTERN.test(request.version)) {
    problems.push(`Version "${request.version}" must look like 1.2.3.`);
  }
  if (request.action === 'submit-existing') {
    if (!UUID_PATTERN.test(request.buildId)) {
      problems.push('submit-existing needs the ID of the EAS build to submit.');
    }
  } else if (request.buildId !== '') {
    problems.push(`A build ID goes only with submit-existing. ${request.action} makes its own build.`);
  }
  const branch = `refs/heads/${request.defaultBranch}`;
  if (request.defaultBranch === '' || (request.ref !== branch && !request.ref.startsWith('refs/tags/'))) {
    problems.push(`Release from ${branch} or a tag, not ${request.ref || 'an unknown ref'}.`);
  }
  return problems;
}

/**
 * Checks the output of `eas build --json` (a list) or `eas build:view --json`
 * (one build). Exactly one finished store build must match every expectation,
 * so `eas submit --id` sends the binary that was checked and no other.
 */
export function verifyBuild(output: unknown, expected: ExpectedBuild): { buildId?: string; problems: string[] } {
  const builds = Array.isArray(output) ? output : [output];
  if (builds.length !== 1) {
    return { problems: [`Expected one build, found ${builds.length}.`] };
  }
  const build = asRecord(builds[0]);
  if (!build) return { problems: ['The build JSON is not an object.'] };

  const problems: string[] = [];
  const expect = (label: string, actual: unknown, wanted: unknown) => {
    if (actual !== wanted) problems.push(`${label} is ${JSON.stringify(actual ?? null)}, expected ${JSON.stringify(wanted)}.`);
  };
  const id = build.id;
  if (typeof id !== 'string' || !UUID_PATTERN.test(id)) problems.push('The build has no valid ID.');
  expect('platform', build.platform, expected.platform.toUpperCase());
  expect('status', build.status, 'FINISHED');
  if (build.error != null) problems.push(`The build reports an error: ${JSON.stringify(build.error)}.`);
  expect('buildProfile', build.buildProfile, 'production');
  expect('distribution', build.distribution, 'STORE');
  if (build.isForIosSimulator === true) problems.push('The build is for the iOS simulator.');
  expect('appIdentifier', build.appIdentifier, expected.identity);
  expect('appVersion', build.appVersion, expected.version);
  expect('gitCommitHash', typeof build.gitCommitHash === 'string' ? build.gitCommitHash.toLowerCase() : build.gitCommitHash, expected.commit.toLowerCase());

  const buildVersion = build.appBuildVersion;
  const versionOk =
    typeof buildVersion === 'string' &&
    (expected.platform === 'ios'
      ? /^\d+(\.\d+){0,2}$/.test(buildVersion)
      : /^[1-9]\d*$/.test(buildVersion) && Number(buildVersion) <= MAX_VERSION_CODE);
  if (!versionOk) problems.push(`appBuildVersion ${JSON.stringify(buildVersion ?? null)} is not a valid ${expected.platform} build number.`);

  const app = asRecord(build.app);
  expect('app.id', app?.id, expected.projectId);
  if (expected.owner !== undefined) expect('app.ownerAccount.name', asRecord(app?.ownerAccount)?.name, expected.owner);

  const buildUrl = asRecord(build.artifacts)?.buildUrl;
  let artifactOk = false;
  if (typeof buildUrl === 'string') {
    try {
      const url = new URL(buildUrl);
      artifactOk = url.protocol === 'https:' && url.pathname.endsWith(ARTIFACT_EXTENSION[expected.platform]);
    } catch {
      artifactOk = false;
    }
  }
  if (!artifactOk) {
    problems.push(`artifacts.buildUrl must be an https link to an ${ARTIFACT_EXTENSION[expected.platform]} file.`);
  }
  return problems.length === 0 && typeof id === 'string' ? { buildId: id, problems } : { problems };
}

/**
 * Puts the App Store Connect app ID into submit.production.ios, then checks
 * the submit profile for the platform. The file goes back to what it was when
 * the check fails, and always with `checkOnly`, so a later `eas build` still
 * sees a clean checkout.
 */
export function prepareSubmit(options: {
  projectDir: string;
  platform: Platform;
  ascAppId?: string;
  checkOnly: boolean;
  env: Record<string, string | undefined>;
}): PreflightFinding[] {
  const easPath = join(options.projectDir, 'eas.json');
  const original = readFileSync(easPath, 'utf8');
  const findings: PreflightFinding[] = [];
  let next = original;

  if (options.platform === 'ios') {
    const ascAppId = options.ascAppId?.trim() ?? '';
    const eas = JSON.parse(original) as JsonRecord;
    const submit = asRecord(eas.submit) ?? {};
    const production = asRecord(submit.production) ?? {};
    const ios = asRecord(production.ios) ?? {};
    if (!ASC_APP_ID_PATTERN.test(ascAppId)) {
      findings.push({
        severity: 'error',
        code: 'submit_asc_app_id',
        message: 'GLOBE_ASC_APP_ID must be the numeric Apple ID of the app in App Store Connect.',
      });
    } else if (ios.ascAppId !== undefined && ios.ascAppId !== ascAppId) {
      findings.push({
        severity: 'error',
        code: 'submit_asc_app_id',
        message: `eas.json already names App Store Connect app ${String(ios.ascAppId)}, not ${ascAppId}.`,
      });
    } else {
      eas.submit = { ...submit, production: { ...production, ios: { ...ios, ascAppId } } };
      next = `${JSON.stringify(eas, null, 2)}\n`;
    }
  }
  if (findings.length > 0) return findings;

  const write = (text: string) => {
    if (text === readFileSync(easPath, 'utf8')) return;
    const temporary = `${easPath}.${process.pid}.tmp`;
    writeFileSync(temporary, text);
    renameSync(temporary, easPath);
  };
  write(next);
  let kept = false;
  try {
    const report = runPreflight({
      projectDir: options.projectDir,
      profile: 'production',
      platform: options.platform,
      env: options.env,
      submit: true,
    });
    findings.push(...report.errors.filter((finding) => SUBMIT_CODES.test(finding.code)));
    kept = findings.length === 0 && !options.checkOnly;
  } finally {
    if (!kept) write(original);
  }
  return findings;
}

function parseFlags(argv: string[], valued: string[], switches: string[] = []) {
  const values = new Map<string, string>();
  const set = new Set<string>();
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i] ?? '';
    const name = arg.replace(/^--/, '');
    if (switches.includes(name)) {
      set.add(name);
    } else if (valued.includes(name)) {
      const value = argv[i + 1];
      if (value === undefined) throw new Error(`${arg} requires a value.`);
      values.set(name, value);
      i += 1;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  const required = (name: string) => {
    const value = values.get(name);
    if (value === undefined) throw new Error(`--${name} is required.`);
    return value;
  };
  return { values, set, required };
}

function requirePlatform(value: string): Platform {
  if (!isPlatform(value)) throw new Error(`--platform must be ios or android, not "${value}".`);
  return value;
}

function fail(problems: string[]): void {
  for (const problem of problems) console.error(`  ERROR: ${problem}`);
  process.exitCode = 1;
}

function main(argv: string[]): void {
  const [command, ...rest] = argv;
  const projectDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  if (command === 'request') {
    const flags = parseFlags(rest, ['platform', 'action', 'identity', 'version', 'build-id', 'ref', 'default-branch']);
    const problems = checkRequest({
      platform: flags.required('platform'),
      action: flags.required('action'),
      identity: flags.required('identity'),
      version: flags.required('version'),
      buildId: flags.values.get('build-id') ?? '',
      ref: flags.required('ref'),
      defaultBranch: flags.required('default-branch'),
    });
    if (problems.length > 0) return fail(problems);
    console.log('Request accepted.');
  } else if (command === 'verify-build') {
    const flags = parseFlags(rest, ['platform', 'build-json', 'identity', 'version', 'commit', 'project', 'owner', 'build-id']);
    const commit = flags.required('commit');
    const projectId = flags.required('project');
    if (!COMMIT_PATTERN.test(commit)) throw new Error('--commit must be a full 40-character commit hash.');
    if (!UUID_PATTERN.test(projectId)) throw new Error('--project must be the EAS project UUID.');
    const owner = flags.values.get('owner');
    const result = verifyBuild(JSON.parse(readFileSync(flags.required('build-json'), 'utf8')), {
      platform: requirePlatform(flags.required('platform')),
      identity: flags.required('identity'),
      version: flags.required('version'),
      commit,
      projectId,
      ...(owner ? { owner } : {}),
    });
    if (!result.buildId) return fail(result.problems);
    const requested = flags.values.get('build-id');
    if (requested !== undefined && result.buildId.toLowerCase() !== requested.toLowerCase()) {
      return fail(['The returned build ID differs from the requested build.']);
    }
    console.log(result.buildId);
  } else if (command === 'prepare-submit') {
    const flags = parseFlags(rest, ['platform', 'asc-app-id', 'project-dir'], ['check-only']);
    const findings = prepareSubmit({
      projectDir: resolve(flags.values.get('project-dir') ?? projectDir),
      platform: requirePlatform(flags.required('platform')),
      ascAppId: flags.values.get('asc-app-id'),
      checkOnly: flags.set.has('check-only'),
      env: process.env,
    });
    if (findings.length > 0) return fail(findings.map((finding) => `[${finding.code}] ${finding.message}`));
    console.log(flags.set.has('check-only') ? 'Submit profile is ready.' : 'Submit profile written and checked.');
  } else {
    throw new Error('Usage: node scripts/release-distribution.ts request|verify-build|prepare-submit [flags]');
  }
}

if (isMainModule(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
