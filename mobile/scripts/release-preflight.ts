// Preflight checks for Globe mobile Expo/EAS builds and releases.
// Run directly via `node scripts/release-preflight.ts --profile production --platform all`
// or import `runPreflight` in tests against synthetic project directories.

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { relayAddress } from '../src/connect/relay.ts';

export type BuildProfile = 'development' | 'preview' | 'production';
export type TargetPlatform = 'ios' | 'android' | 'all';

export type PreflightOptions = {
  projectDir: string;
  profile: BuildProfile;
  platform: TargetPlatform;
  env: Record<string, string | undefined>;
  allowNoRelay?: boolean;
  requireEasProject?: boolean;
  /** Rebuild the file list EAS uploads from Git, and check it. */
  archive?: boolean;
  /** Check the submit profile of the same name. */
  submit?: boolean;
  /** The bundle ID or application ID the operator means to ship. Needs one platform. */
  expectIdentity?: string;
  /** The `version` the operator means to ship. */
  expectVersion?: string;
};

export type PreflightFinding = {
  severity: 'error' | 'warning';
  code: string;
  message: string;
};

export type PreflightReport = {
  ok: boolean;
  profile: BuildProfile;
  platform: TargetPlatform;
  errors: PreflightFinding[];
  warnings: PreflightFinding[];
  resolved: {
    name?: string;
    slug?: string;
    version?: string;
    iosBundleIdentifier?: string;
    androidPackage?: string;
    relayAddress: string | null;
    easProjectId?: string;
    owner?: string;
    appleTeamId?: string;
    appVersionSource?: string;
    archiveFiles?: string[];
  };
};

type JsonRecord = Record<string, unknown>;

const require = createRequire(import.meta.url);
export const SEMVER_PATTERN = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;
export const REVERSE_DNS_PATTERN = /^[a-zA-Z0-9-]+(\.[a-zA-Z0-9-]+)+$/;
export const ANDROID_ID_PATTERN = /^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$/;
export const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const PLACEHOLDER_PATTERN =
  /\b(your[-_]|changeme|replace[-_]?me|todo|placeholder|1234567890|abcde12345)\b/i;
const NON_PUBLIC_HOST_PATTERN =
  /^(localhost|127\.0\.0\.1|0\.0\.0\.0)(:\d+)?$|\.(local|internal|localhost|example|test)(:\d+)?$/i;

const REQUIRED_EASIGNORE_PATTERNS = [
  '/modules/*/android/build',
  '/android',
  '/ios',
  'node_modules',
  '.git',
  '.env',
  '.env.*',
  '.npmrc',
  '*.jks',
  '*.keystore',
  '*.p8',
  '*.p12',
  '*.pfx',
  '*.key',
  '*.mobileprovision',
  '*.pem',
  'credentials.json',
  'google-service-account*.json',
];

const CRITICAL_BUILD_PATHS = [
  'App.tsx',
  'index.ts',
  'app.json',
  'app.config.ts',
  'eas.json',
  'package.json',
  'pnpm-lock.yaml',
  'tsconfig.json',
  'src',
  'assets',
  'plugins',
  'modules',
];

function asRecord(value: unknown): JsonRecord | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as JsonRecord)
    : null;
}

function asString(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function readJsonFile(filePath: string): { data: JsonRecord | null; error?: string } {
  if (!existsSync(filePath)) {
    return { data: null, error: `Missing required file: ${filePath}` };
  }
  try {
    const parsed: unknown = JSON.parse(readFileSync(filePath, 'utf8'));
    const record = asRecord(parsed);
    if (!record) return { data: null, error: `${filePath} must contain a JSON object.` };
    return { data: record };
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    return { data: null, error: `Failed to parse ${filePath}: ${detail}` };
  }
}

function includesIos(platform: TargetPlatform): boolean {
  return platform === 'ios' || platform === 'all';
}

function includesAndroid(platform: TargetPlatform): boolean {
  return platform === 'android' || platform === 'all';
}

function validPort(url: string): boolean {
  const match = /:(\d+)$/.exec(url);
  if (!match) return true;
  const port = Number(match[1]);
  return Number.isInteger(port) && port >= 1 && port <= 65535;
}

function validateRelayForProfile(
  rawRelay: string | undefined,
  profile: BuildProfile,
  allowNoRelay: boolean,
  push: (finding: PreflightFinding) => void,
): string | null {
  if (!rawRelay) {
    if (profile === 'production' && !allowNoRelay) {
      push({
        severity: 'error',
        code: 'relay_missing',
        message:
          'EXPO_PUBLIC_GLOBE_RELAY is unset for production. Set it to your HTTPS relay origin or pass --allow-no-relay for Tailscale-only builds.',
      });
    } else {
      push({
        severity: 'warning',
        code: 'relay_unset',
        message:
          'EXPO_PUBLIC_GLOBE_RELAY is unset; Globe Connect will be disabled in this build.',
      });
    }
    return null;
  }

  const allowDevHttp = profile === 'development';
  const normalized = relayAddress(rawRelay, allowDevHttp);
  if (!normalized || !validPort(normalized)) {
    push({
      severity: 'error',
      code: 'relay_invalid',
      message:
        profile === 'development'
          ? 'EXPO_PUBLIC_GLOBE_RELAY is invalid. Use https://<host>[:port] or a local development origin.'
          : `EXPO_PUBLIC_GLOBE_RELAY is invalid for ${profile}. Use https://<lowercase-host>[:port] with no path or query.`,
    });
    return null;
  }

  if (profile !== 'development') {
    const host = normalized.slice(normalized.indexOf('//') + 2);
    if (NON_PUBLIC_HOST_PATTERN.test(host) || /(?:^|\.)example\.(com|org|net)(:\d+)?$/i.test(host)) {
      push({
        severity: 'error',
        code: 'relay_non_public_host',
        message: `EXPO_PUBLIC_GLOBE_RELAY points to a local or example host. Set the ${profile} relay address.`,
      });
      return null;
    }
  }

  return normalized;
}

function loadExpoProjectConfig(projectDir: string, env: Record<string, string | undefined>) {
  const expoConfigMod = require('expo/config') as {
    getConfig: (
      root: string,
      opts?: { skipSDKVersionRequirement?: boolean },
    ) => {
      exp: JsonRecord;
      pkg: JsonRecord;
      hasUnusedStaticConfig: boolean;
      dynamicConfigPath: string | null;
      staticConfigPath: string | null;
    };
  };

  // Preserve and restore process.env cleanly so preflight stays isolated in tests.
  const trackedKeys = new Set([...Object.keys(process.env), ...Object.keys(env)]);
  const previous = new Map<string, string | undefined>();
  for (const key of trackedKeys) {
    previous.set(key, process.env[key]);
    const next = env[key];
    if (next === undefined) delete process.env[key];
    else process.env[key] = next;
  }

  // Clear cached dynamic config modules so synthetic test fixtures and env edits reload cleanly.
  for (const candidate of ['app.config.ts', 'app.config.js', 'app.config.mjs', 'app.config.cjs']) {
    const full = resolve(projectDir, candidate);
    delete require.cache[full];
    delete require.cache[full.replace(/\.ts$/, '.js')];
  }

  try {
    return expoConfigMod.getConfig(projectDir, { skipSDKVersionRequirement: true });
  } finally {
    for (const [key, value] of previous) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
}

function hasPlugin(plugins: unknown[], name: string): { found: boolean; options?: JsonRecord } {
  for (const entry of plugins) {
    if (entry === name) return { found: true };
    if (Array.isArray(entry) && entry[0] === name) {
      return { found: true, options: asRecord(entry[1]) ?? undefined };
    }
  }
  return { found: false };
}

function checkPlaceholders(
  value: unknown,
  pathLabel: string,
  push: (finding: PreflightFinding) => void,
): void {
  if (typeof value === 'string') {
    if (PLACEHOLDER_PATTERN.test(value)) {
      push({
        severity: 'error',
        code: 'placeholder_value',
        message: `${pathLabel} contains a placeholder value ("${value}"). Remove placeholder IDs before release.`,
      });
    }
    return;
  }
  if (Array.isArray(value)) {
    value.forEach((item, index) => checkPlaceholders(item, `${pathLabel}[${index}]`, push));
    return;
  }
  const record = asRecord(value);
  if (record) {
    for (const [key, child] of Object.entries(record)) {
      checkPlaceholders(child, `${pathLabel}.${key}`, push);
    }
  }
}

function archiveRules(path: string): string[] {
  return readFileSync(path, 'utf8')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('#'));
}

function checkEasIgnore(projectDir: string, push: (finding: PreflightFinding) => void): void {
  const ignorePath = join(projectDir, '.easignore');
  if (!existsSync(ignorePath)) {
    push({
      severity: 'error',
      code: 'easignore_missing',
      message: `Missing ${ignorePath}. Add .easignore so local secrets and test files are excluded from EAS archives.`,
    });
    return;
  }

  const lines = archiveRules(ignorePath);
  const lineSet = new Set(lines);
  // EAS reads one ignore file at the Git root, not both. Express the
  // standalone rules relative to that root, preserving their order.
  const root = dirname(projectDir);
  if (projectDir === join(root, 'mobile') && (existsSync(join(root, '.git')) || existsSync(join(root, 'Cargo.toml')))) {
    const rootPath = join(root, '.easignore');
    const expected = ['*', '!/mobile', ...lines.slice(1).map((line) => line.replace(/^(!?)\//, '$1/mobile/'))];
    if (!existsSync(rootPath) || archiveRules(rootPath).join('\n') !== expected.join('\n')) {
      push({
        severity: 'error',
        code: 'easignore_root',
        message: 'Keep the repository .easignore limited to mobile/ and in sync with mobile/.easignore.',
      });
    }
  }
  if (lines[0] !== '*' || lines.slice(1).some((line) => line.startsWith('!') && !line.startsWith('!/'))) {
    push({
      severity: 'error',
      code: 'easignore_scope',
      message: 'Start .easignore with * and include build inputs with rooted !/ patterns.',
    });
  }
  if (lineSet.has('android/') || lineSet.has('android')) {
    push({
      severity: 'error',
      code: 'easignore_native_module',
      message: 'Use /android to exclude only the generated project. android/ also drops the local Globe module.',
    });
  }

  for (const required of REQUIRED_EASIGNORE_PATTERNS) {
    if (!lineSet.has(required)) {
      push({
        severity: 'error',
        code: 'easignore_incomplete',
        message: `.easignore is missing required exclusion "${required}".`,
      });
    }
  }

  for (const critical of CRITICAL_BUILD_PATHS) {
    if (
      !lineSet.has(`!/${critical}`) ||
      (['src', 'assets', 'plugins', 'modules'].includes(critical) && !lineSet.has(`!/${critical}/**`)) ||
      lineSet.has(critical) ||
      lineSet.has(`/${critical}`) ||
      lineSet.has(`${critical}/`) ||
      lineSet.has(`/${critical}/`)
    ) {
      push({
        severity: 'error',
        code: 'easignore_excludes_source',
        message: `.easignore excludes required build input "${critical}".`,
      });
    }
  }
}

export type Platform = 'ios' | 'android';

const PROFILE_RULES: Record<
  BuildProfile,
  { distribution: string; environment: string; iosConfiguration?: string; androidType?: string }
> = {
  development: { distribution: 'internal', environment: 'development' },
  preview: { distribution: 'internal', environment: 'preview', iosConfiguration: 'Release', androidType: 'apk' },
  production: {
    distribution: 'store',
    environment: 'production',
    iosConfiguration: 'Release',
    androidType: 'app-bundle',
  },
};

// The file names the .easignore lists exclude. One of them in the archive means the rules changed.
const SECRET_FILE_PATTERN =
  /(^|\/)(\.env(\.[^/]*)?|\.npmrc|credentials\.json|google-service-account[^/]*\.json|[^/]*\.(jks|keystore|p8|p12|pfx|key|mobileprovision|pem))$/;
const ARCHIVE_TOP_LEVEL = new Set([...CRITICAL_BUILD_PATHS, 'THIRD_PARTY.md']);
const NATIVE_MODULE_SOURCE = 'modules/globe-android/android/src/';
const ASC_APP_ID_PATTERN = /^\d{1,30}$/;

export function selectedPlatforms(platform: TargetPlatform): Platform[] {
  return platform === 'all' ? ['ios', 'android'] : [platform];
}

// EAS merges a profile over the one it extends, and env, ios and android one level deeper.
function mergeProfile(base: JsonRecord, update: JsonRecord): JsonRecord {
  const merged: JsonRecord = { ...base, ...update };
  for (const key of ['env', 'ios', 'android']) {
    const from = asRecord(base[key]);
    const to = asRecord(update[key]);
    if (from && to) merged[key] = mergeProfile(from, to);
  }
  return merged;
}

/**
 * Resolves a build or submit profile the way EAS CLI does: at most five
 * `extends` links, then the platform's own section over the shared fields.
 */
export function resolveProfiles(
  section: JsonRecord | null,
  name: string,
  kind: 'build' | 'submit',
  platforms: Platform[],
): Partial<Record<Platform, JsonRecord>> | { error: string } {
  const chain: JsonRecord[] = [];
  for (let current = name; ; ) {
    if (chain.length === 5) {
      return { error: `eas.json ${kind}.${name} extends more than four profiles, or extends itself.` };
    }
    const entry = asRecord(section?.[current]);
    if (!entry) {
      return {
        error:
          current === name
            ? `eas.json is missing ${kind}.${name}.`
            : `eas.json ${kind}.${name} extends the missing profile "${current}".`,
      };
    }
    const { extends: parent, ...fields } = entry;
    chain.unshift(fields);
    if (parent === undefined) break;
    if (typeof parent !== 'string') return { error: `eas.json ${kind}.${current}.extends must name a profile.` };
    current = parent;
  }
  const merged = chain.reduce(mergeProfile, {});
  const { ios, android, ...shared } = merged;
  const sections: Record<Platform, unknown> = { ios, android };
  const resolved: Partial<Record<Platform, JsonRecord>> = {};
  for (const platform of platforms) {
    const own = asRecord(sections[platform]) ?? {};
    resolved[platform] = kind === 'build' ? mergeProfile(shared, own) : own;
  }
  return resolved;
}

function git(cwd: string, args: string[]): string {
  // A repository setting can name a file system monitor command. Never run one.
  return execFileSync('git', ['-c', 'core.fsmonitor=false', '-c', 'core.quotePath=false', ...args], {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    maxBuffer: 64 * 1024 * 1024,
  });
}

function gitPaths(cwd: string, args: string[]): string[] {
  return git(cwd, [...args, '-z']).split('\0').filter((path) => path.length > 0);
}

function sample(paths: string[]): string {
  const shown = paths.slice(0, 5).join(', ');
  return paths.length > 5 ? `${shown} and ${paths.length - 5} more` : shown;
}

/**
 * Lists what `eas build` uploads with `requireCommit`: EAS clones the last
 * commit, then deletes every tracked file that
 * `git ls-files --cached --ignored --exclude-from=<root>/.easignore` names.
 * Returns the paths inside the project, relative to it.
 */
function checkArchive(
  projectDir: string,
  requireCommit: boolean,
  push: (finding: PreflightFinding) => void,
): string[] | undefined {
  if (!requireCommit) {
    push({
      severity: 'error',
      code: 'archive_require_commit',
      message:
        'Set cli.requireCommit to true in eas.json. Without it EAS also uploads uncommitted and untracked files, so nobody can say what a build contained.',
    });
  }
  let root: string;
  try {
    root = realpathSync(git(projectDir, ['rev-parse', '--show-toplevel']).trim());
  } catch {
    push({
      severity: 'error',
      code: 'archive_no_git',
      message: `${projectDir} is not inside a Git checkout, so the archive can't be rebuilt.`,
    });
    return undefined;
  }
  const changed = gitPaths(root, ['--no-optional-locks', 'status', '--porcelain', '--untracked-files=all']);
  if (changed.length > 0) {
    push({
      severity: 'error',
      code: 'archive_dirty',
      message: `Commit or remove local changes before a release build. EAS uploads only the last commit. Changed: ${sample(changed.map((entry) => entry.trim()))}.`,
    });
  }
  const rulesPath = join(root, '.easignore');
  if (!existsSync(rulesPath)) {
    push({
      severity: 'error',
      code: 'archive_unfiltered',
      message: `Missing ${rulesPath}. EAS reads the ignore file at the Git root and would upload the whole repository.`,
    });
    return undefined;
  }
  if (!archiveRules(rulesPath).includes('.git')) {
    push({
      severity: 'error',
      code: 'archive_git_history',
      message: 'The root .easignore must list .git, or EAS uploads the repository history.',
    });
  }
  const ignored = new Set(gitPaths(root, ['ls-files', '--cached', '--ignored', `--exclude-from=${rulesPath}`]));
  const uploaded = gitPaths(root, ['ls-files', '--cached']).filter((path) => !ignored.has(path));
  const prefix = relative(root, realpathSync(projectDir)).split(sep).join('/');
  const inside = (path: string) => prefix === '' || path.startsWith(`${prefix}/`);
  const files = uploaded.filter(inside).map((path) => (prefix === '' ? path : path.slice(prefix.length + 1)));

  const outside = uploaded.filter((path) => !inside(path));
  if (outside.length > 0) {
    push({
      severity: 'error',
      code: 'archive_outside_project',
      message: `The archive would include files outside ${prefix}: ${sample(outside)}.`,
    });
  }
  const secrets = uploaded.filter((path) => SECRET_FILE_PATTERN.test(path));
  if (secrets.length > 0) {
    push({
      severity: 'error',
      code: 'archive_secret',
      message: `The archive would include credential files: ${sample(secrets)}.`,
    });
  }
  const unexpected = files.filter((path) => !ARCHIVE_TOP_LEVEL.has(path.split('/')[0] ?? ''));
  if (unexpected.length > 0) {
    push({
      severity: 'error',
      code: 'archive_unexpected',
      message: `The archive would include files that are not build inputs: ${sample(unexpected)}.`,
    });
  }
  const missing = [...CRITICAL_BUILD_PATHS, NATIVE_MODULE_SOURCE].filter(
    (input) => !files.some((path) => path === input || path.startsWith(input.endsWith('/') ? input : `${input}/`)),
  );
  if (missing.length > 0) {
    push({
      severity: 'error',
      code: 'archive_missing_input',
      message: `The archive would leave out committed build inputs: ${missing.join(', ')}.`,
    });
  }
  return files;
}

function checkSubmit(
  easJson: JsonRecord,
  profile: BuildProfile,
  platforms: Platform[],
  identity: { ios?: string; android?: string; appleTeamId?: string },
  push: (finding: PreflightFinding) => void,
): void {
  if (profile !== 'production') {
    push({
      severity: 'error',
      code: 'submit_requires_store',
      message: `Only production builds go to the stores. ${profile} builds are for internal distribution.`,
    });
    return;
  }
  const resolved = resolveProfiles(asRecord(easJson.submit), profile, 'submit', platforms);
  if ('error' in resolved) {
    push({ severity: 'error', code: 'submit_profile_missing', message: resolved.error });
    return;
  }
  const mismatch = (field: string, actual: unknown, expected: string | undefined) => {
    if (actual !== undefined && actual !== expected) {
      push({
        severity: 'error',
        code: 'submit_identity_mismatch',
        message: `eas.json submit.${profile}.${field} is "${String(actual)}", but the app is "${expected ?? ''}".`,
      });
    }
  };
  const android = resolved.android;
  if (android) {
    // EAS defaults releaseStatus to "completed", which sends the upload to testers at once.
    if ((android.releaseStatus ?? 'completed') !== 'draft') {
      push({
        severity: 'error',
        code: 'submit_android_release_status',
        message: `Set submit.${profile}.android.releaseStatus to "draft". A draft reaches nobody until someone releases it in Play Console.`,
      });
    }
    mismatch('android.applicationId', android.applicationId, identity.android);
  }
  const ios = resolved.ios;
  if (ios) {
    const ascAppId = ios.ascAppId;
    if (typeof ascAppId !== 'string' || !ASC_APP_ID_PATTERN.test(ascAppId)) {
      push({
        severity: 'error',
        code: 'submit_asc_app_id',
        message: `submit.${profile}.ios.ascAppId must be the app's numeric Apple ID from App Store Connect. EAS can't submit without it in non-interactive mode. Run release-distribution.ts prepare-submit with GLOBE_ASC_APP_ID.`,
      });
    }
    mismatch('ios.appleTeamId', ios.appleTeamId, identity.appleTeamId);
    mismatch('ios.bundleIdentifier', ios.bundleIdentifier, identity.ios);
  }
}

export function runPreflight(options: PreflightOptions): PreflightReport {
  const findings: PreflightFinding[] = [];
  const push = (finding: PreflightFinding) => {
    if (!findings.some((item) => item.code === finding.code && item.message === finding.message)) {
      findings.push(finding);
    }
  };
  const projectDir = resolve(options.projectDir);

  const easRead = readJsonFile(join(projectDir, 'eas.json'));
  if (easRead.error) {
    push({ severity: 'error', code: 'eas_json_invalid', message: easRead.error });
  }
  const easJson = easRead.data;
  const cliConfig = asRecord(easJson?.cli);
  const appVersionSource = asString(cliConfig?.appVersionSource);
  if (easJson) {
    if (appVersionSource !== 'remote' && appVersionSource !== 'local') {
      push({
        severity: 'error',
        code: 'eas_app_version_source',
        message: 'eas.json cli.appVersionSource must be "remote" or "local".',
      });
    }
    checkPlaceholders(easJson, 'eas.json', push);
  }

  const platforms = selectedPlatforms(options.platform);
  const builds = resolveProfiles(asRecord(easJson?.build), options.profile, 'build', platforms);
  if (easJson && 'error' in builds) {
    push({ severity: 'error', code: 'eas_profile_missing', message: builds.error });
  }
  const buildProfiles = 'error' in builds ? {} : builds;
  const rules = PROFILE_RULES[options.profile];
  for (const [platform, build] of Object.entries(buildProfiles) as [Platform, JsonRecord][]) {
    const label = `eas.json build.${options.profile}`;
    if (build.distribution !== rules.distribution) {
      push({
        severity: 'error',
        code: `${options.profile}_distribution`,
        message: `${label}.distribution must be "${rules.distribution}".`,
      });
    }
    if (build.environment !== rules.environment) {
      push({
        severity: 'error',
        code: `${options.profile}_environment`,
        message: `${label}.environment must be "${rules.environment}".`,
      });
    }
    if (platform === 'ios' && rules.iosConfiguration && build.buildConfiguration !== rules.iosConfiguration) {
      push({
        severity: 'error',
        code: `${options.profile}_ios_config`,
        message: `${label}.ios.buildConfiguration must be "${rules.iosConfiguration}".`,
      });
    }
    if (platform === 'android' && rules.androidType && build.buildType !== rules.androidType) {
      push({
        severity: 'error',
        code: `${options.profile}_android_type`,
        message: `${label}.android.buildType must be "${rules.androidType}".`,
      });
    }
    if (options.profile !== 'production') continue;
    if (build.developmentClient === true || build.simulator === true || build.credentialsSource === 'local') {
      push({
        severity: 'error',
        code: 'production_store_binary',
        message: `${label} must not set developmentClient, ios.simulator or credentialsSource "local". The stores take only release builds signed with the credentials kept on EAS.`,
      });
    }
    if (appVersionSource === 'remote' && build.autoIncrement !== true) {
      push({
        severity: 'error',
        code: 'production_auto_increment',
        message: `${label}.autoIncrement must be true. With remote versions EAS otherwise reuses the last build number, and the store refuses a second upload with it.`,
      });
    }
  }

  if (appVersionSource === 'remote') {
    for (const [platform, name] of [
      ['ios', 'GLOBE_IOS_BUILD_NUMBER'],
      ['android', 'GLOBE_ANDROID_VERSION_CODE'],
    ] as const) {
      if (platforms.includes(platform) && options.env[name]?.trim()) {
        push({
          severity: 'error',
          code: 'version_override_ignored',
          message: `${name} is set, but cli.appVersionSource is "remote", so EAS ignores it and uses the build number it keeps. Unset it.`,
        });
      }
    }
  }

  let exp: JsonRecord | null = null;
  let pkg: JsonRecord | null = null;
  try {
    const loaded = loadExpoProjectConfig(projectDir, options.env);
    exp = loaded.exp;
    pkg = loaded.pkg;
    if (loaded.hasUnusedStaticConfig) {
      push({
        severity: 'error',
        code: 'unused_static_config',
        message: 'app.config.ts must spread `{ ...config }` from app.json.',
      });
    }
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    push({
      severity: 'error',
      code: 'expo_config_error',
      message: `Failed to evaluate Expo config: ${detail}`,
    });
  }

  const pkgDeps = asRecord(pkg?.dependencies);
  const pkgDevDeps = asRecord(pkg?.devDependencies);
  const hasDevClient = Boolean(pkgDeps?.['expo-dev-client'] ?? pkgDevDeps?.['expo-dev-client']);
  if (Object.values(buildProfiles).some((build) => build.developmentClient === true) && !hasDevClient) {
    push({
      severity: 'error',
      code: 'missing_dev_client',
      message: `eas.json build.${options.profile} sets developmentClient: true, but expo-dev-client is not installed in package.json.`,
    });
  }

  const name = asString(exp?.name);
  const slug = asString(exp?.slug);
  const scheme = asString(exp?.scheme);
  const version = asString(exp?.version);
  const owner = asString(exp?.owner);
  const ios = asRecord(exp?.ios);
  const android = asRecord(exp?.android);
  const extra = asRecord(exp?.extra);
  const extraEas = asRecord(extra?.eas);
  const easProjectId = asString(extraEas?.projectId);
  const iosBundleId = asString(ios?.bundleIdentifier);
  const androidPackage = asString(android?.package);
  const appleTeamId = asString(ios?.appleTeamId);

  if (exp) {
    if (!name || !slug || !scheme) {
      push({
        severity: 'error',
        code: 'app_identity_missing',
        message: 'Expo config must define non-empty name, slug, and scheme.',
      });
    }
    if (!version || !SEMVER_PATTERN.test(version)) {
      push({
        severity: 'error',
        code: 'app_version_invalid',
        message: `Expo version "${version ?? ''}" must be semantic version X.Y.Z.`,
      });
    }

    const plugins = Array.isArray(exp.plugins) ? exp.plugins : [];
    for (const requiredPlugin of ['expo-secure-store', 'expo-camera', './plugins/alerts/index.cjs']) {
      if (!hasPlugin(plugins, requiredPlugin).found) {
        push({
          severity: 'error',
          code: 'plugin_missing',
          message: `Expo plugins must include "${requiredPlugin}".`,
        });
      }
    }
    const sqlite = hasPlugin(plugins, 'expo-sqlite');
    if (!sqlite.found || sqlite.options?.useSQLCipher !== true) {
      push({
        severity: 'error',
        code: 'sqlcipher_missing',
        message: 'Expo plugins must enable ["expo-sqlite", { "useSQLCipher": true }].',
      });
    }

    const icon = asString(exp.icon);
    if (!icon || !existsSync(resolve(projectDir, icon))) {
      push({
        severity: 'error',
        code: 'icon_missing',
        message: `App icon path "${icon ?? ''}" does not exist.`,
      });
    }

    if (includesIos(options.platform)) {
      if (!iosBundleId || !REVERSE_DNS_PATTERN.test(iosBundleId)) {
        push({
          severity: 'error',
          code: 'ios_bundle_id_invalid',
          message: `ios.bundleIdentifier "${iosBundleId ?? ''}" must be a reverse-DNS identifier.`,
        });
      } else {
        const buildExp = asRecord(asRecord(asRecord(extraEas?.build)?.experimental)?.ios);
        const extensions = Array.isArray(buildExp?.appExtensions) ? buildExp.appExtensions : [];
        const expectedExtId = `${iosBundleId}.alerts`;
        const expectedGroup = `group.${iosBundleId}.alerts`;
        const alertsExt = extensions
          .map((item) => asRecord(item))
          .find((item) => asString(item?.targetName) === 'GlobeAlerts');
        const extGroups = asRecord(alertsExt?.entitlements)?.[
          'com.apple.security.application-groups'
        ];
        if (
          !alertsExt ||
          asString(alertsExt.bundleIdentifier) !== expectedExtId ||
          !Array.isArray(extGroups) ||
          !extGroups.includes(expectedGroup)
        ) {
          push({
            severity: 'error',
            code: 'ios_alerts_extension_missing',
            message: `extra.eas.build.experimental.ios.appExtensions must declare GlobeAlerts (${expectedExtId}) with App Group ${expectedGroup}.`,
          });
        }
      }

      for (const alertAsset of [
        'plugins/alerts/index.cjs',
        'plugins/alerts/Alert.swift',
        'plugins/alerts/NotificationService.swift',
        'plugins/alerts/Info.plist',
        'plugins/alerts/Alerts.entitlements',
      ]) {
        if (!existsSync(join(projectDir, alertAsset))) {
          push({
            severity: 'error',
            code: 'alerts_plugin_incomplete',
            message: `Missing iOS alerts extension file: ${alertAsset}`,
          });
        }
      }

      if (appVersionSource === 'local' && options.profile === 'production' && !asString(ios?.buildNumber)) {
        push({
          severity: 'error',
          code: 'ios_build_number_missing',
          message: 'appVersionSource is "local"; set GLOBE_IOS_BUILD_NUMBER for production iOS builds.',
        });
      }

      const infoPlist = asRecord(ios?.infoPlist);
      if (
        options.profile === 'production' &&
        typeof infoPlist?.ITSAppUsesNonExemptEncryption !== 'boolean'
      ) {
        push({
          severity: 'warning',
          code: 'ios_export_compliance_unset',
          message:
            'ITSAppUsesNonExemptEncryption is unset (Globe uses SQLCipher and Noise/HPKE). Set GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION after export review or answer in App Store Connect.',
        });
      }
    }

    if (includesAndroid(options.platform)) {
      if (!androidPackage || !ANDROID_ID_PATTERN.test(androidPackage)) {
        push({
          severity: 'error',
          code: 'android_package_invalid',
          message: 'Use an Android application ID with at least two dot-separated names starting with a letter.',
        });
      }
      if (android?.allowBackup !== false) {
        push({
          severity: 'error',
          code: 'android_allow_backup',
          message: 'android.allowBackup must be false to protect the sealed database and device keys.',
        });
      }
      const adaptiveIcon = asString(asRecord(android?.adaptiveIcon)?.foregroundImage);
      if (!adaptiveIcon || !existsSync(resolve(projectDir, adaptiveIcon))) {
        push({
          severity: 'error',
          code: 'android_icon_missing',
          message: `android.adaptiveIcon.foregroundImage "${adaptiveIcon ?? ''}" does not exist.`,
        });
      }
      const autolinkExclude = asRecord(asRecord(asRecord(pkg?.expo)?.autolinking)?.android)
        ?.exclude;
      if (!Array.isArray(autolinkExclude) || !autolinkExclude.includes('expo-notifications')) {
        push({
          severity: 'error',
          code: 'android_notifications_not_excluded',
          message: 'package.json expo.autolinking.android.exclude must include "expo-notifications".',
        });
      }
      if (!existsSync(join(projectDir, 'modules/globe-android/expo-module.config.json'))) {
        push({
          severity: 'error',
          code: 'android_module_missing',
          message: 'Missing local Android module at modules/globe-android/expo-module.config.json.',
        });
      }
      if (
        appVersionSource === 'local' &&
        options.profile === 'production' &&
        typeof android?.versionCode !== 'number'
      ) {
        push({
          severity: 'error',
          code: 'android_version_code_missing',
          message:
            'appVersionSource is "local"; set GLOBE_ANDROID_VERSION_CODE for production Android builds.',
        });
      }
    }
  }

  if (easProjectId && !UUID_PATTERN.test(easProjectId)) {
    push({
      severity: 'error',
      code: 'eas_project_id_invalid',
      message: `extra.eas.projectId "${easProjectId}" must be a UUID.`,
    });
  } else if (!easProjectId) {
    if (options.requireEasProject) {
      push({
        severity: 'error',
        code: 'eas_project_id_missing',
        message: 'Set EAS_PROJECT_ID (or GLOBE_EAS_PROJECT_ID) before running EAS builds.',
      });
    } else if (options.profile === 'production') {
      push({
        severity: 'warning',
        code: 'eas_project_id_unset',
        message:
          'EAS_PROJECT_ID is unset; pass EAS_PROJECT_ID (or link via `eas init`) when running remote EAS builds.',
      });
    }
  }

  const profileRelays = Object.values(buildProfiles).map((build) =>
    asString(asRecord(build.env)?.EXPO_PUBLIC_GLOBE_RELAY)?.trim(),
  );
  const rawRelay = options.env.EXPO_PUBLIC_GLOBE_RELAY?.trim() || profileRelays.find(Boolean) || undefined;
  const resolvedRelay = validateRelayForProfile(
    rawRelay,
    options.profile,
    Boolean(options.allowNoRelay),
    push,
  );

  checkEasIgnore(projectDir, push);

  if (options.expectIdentity !== undefined) {
    const actual =
      options.platform === 'ios' ? iosBundleId : options.platform === 'android' ? androidPackage : undefined;
    if (options.platform === 'all') {
      push({
        severity: 'error',
        code: 'expect_identity_platform',
        message: 'An expected identity names one app. Choose --platform ios or --platform android.',
      });
    } else if (exp && actual !== options.expectIdentity) {
      push({
        severity: 'error',
        code: 'identity_mismatch',
        message: `The ${options.platform} app is "${actual ?? ''}", not the expected "${options.expectIdentity}".`,
      });
    }
  }
  if (options.expectVersion !== undefined && exp && version !== options.expectVersion) {
    push({
      severity: 'error',
      code: 'version_mismatch',
      message: `The app version is "${version ?? ''}", not the expected "${options.expectVersion}".`,
    });
  }
  if (options.submit && easJson) {
    checkSubmit(
      easJson,
      options.profile,
      selectedPlatforms(options.platform),
      { ios: iosBundleId, android: androidPackage, appleTeamId },
      push,
    );
  }
  const archiveFiles = options.archive
    ? checkArchive(projectDir, cliConfig?.requireCommit === true, push)
    : undefined;

  const errors = findings.filter((item) => item.severity === 'error');
  const warnings = findings.filter((item) => item.severity === 'warning');

  return {
    ok: errors.length === 0,
    profile: options.profile,
    platform: options.platform,
    errors,
    warnings,
    resolved: {
      name,
      slug,
      version,
      iosBundleIdentifier: iosBundleId,
      androidPackage,
      relayAddress: resolvedRelay,
      easProjectId,
      owner,
      appleTeamId,
      appVersionSource,
      ...(archiveFiles ? { archiveFiles } : {}),
    },
  };
}

function parseArgs(argv: string[], defaultProjectDir: string) {
  let profile: BuildProfile = 'production';
  let platform: TargetPlatform = 'all';
  let projectDir = defaultProjectDir;
  let allowNoRelay = false;
  let requireEasProject = false;
  let archive = false;
  let submit = false;
  let expectIdentity: string | undefined;
  let expectVersion: string | undefined;
  let json = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--allow-no-relay') {
      allowNoRelay = true;
    } else if (arg === '--require-eas') {
      requireEasProject = true;
    } else if (arg === '--archive') {
      archive = true;
    } else if (arg === '--submit') {
      submit = true;
    } else if (arg === '--expect-identity' || arg === '--expect-version') {
      const value = argv[++i];
      if (!value) throw new Error(`${arg} requires a value.`);
      if (arg === '--expect-identity') expectIdentity = value;
      else expectVersion = value;
    } else if (arg === '--json') {
      json = true;
    } else if (arg === '--profile') {
      const value = argv[++i];
      if (value !== 'development' && value !== 'preview' && value !== 'production') {
        throw new Error(`Invalid --profile "${value ?? ''}". Use development, preview, or production.`);
      }
      profile = value;
    } else if (arg === '--platform') {
      const value = argv[++i];
      if (value !== 'ios' && value !== 'android' && value !== 'all') {
        throw new Error(`Invalid --platform "${value ?? ''}". Use ios, android, or all.`);
      }
      platform = value;
    } else if (arg === '--project-dir') {
      const value = argv[++i];
      if (!value) throw new Error('--project-dir requires a path.');
      projectDir = resolve(value);
    } else if (arg === '--help' || arg === '-h') {
      console.log(
        'Usage: node scripts/release-preflight.ts [--profile development|preview|production] [--platform ios|android|all] [--allow-no-relay] [--require-eas] [--archive] [--submit] [--expect-identity <id>] [--expect-version <x.y.z>] [--json] [--project-dir <path>]',
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  return {
    profile,
    platform,
    projectDir,
    allowNoRelay,
    requireEasProject,
    archive,
    submit,
    expectIdentity,
    expectVersion,
    json,
  };
}

export function isMainModule(url: string): boolean {
  const entry = process.argv[1];
  if (!entry) return false;
  try {
    return pathToFileURL(realpathSync(entry)).href === url;
  } catch {
    return false;
  }
}

if (isMainModule(import.meta.url)) {
  const here = dirname(fileURLToPath(import.meta.url));
  const defaultProjectDir = resolve(here, '..');
  try {
    const args = parseArgs(process.argv.slice(2), defaultProjectDir);
    const report = runPreflight({
      projectDir: args.projectDir,
      profile: args.profile,
      platform: args.platform,
      env: process.env,
      allowNoRelay: args.allowNoRelay,
      requireEasProject: args.requireEasProject,
      archive: args.archive,
      submit: args.submit,
      expectIdentity: args.expectIdentity,
      expectVersion: args.expectVersion,
    });
    if (args.json) {
      console.log(JSON.stringify(report, null, 2));
    } else {
      const status = report.ok ? 'PASS' : 'FAIL';
      console.log(
        `[${status}] mobile release preflight (${report.profile} / ${report.platform}): ${report.errors.length} error(s), ${report.warnings.length} warning(s)`,
      );
      for (const warning of report.warnings) {
        console.warn(`  WARN [${warning.code}]: ${warning.message}`);
      }
      for (const error of report.errors) {
        console.error(`  ERROR [${error.code}]: ${error.message}`);
      }
    }
    process.exitCode = report.ok ? 0 : 1;
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
