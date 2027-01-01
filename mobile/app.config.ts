import type { ConfigContext, ExpoConfig } from 'expo/config';

const DEFAULT_BUNDLE_ID = 'dev.globe.mobile';
const APPLE_TEAM_PATTERN = /^[A-Z0-9]{10}$/;
const REVERSE_DNS_PATTERN = /^[a-zA-Z0-9-]+(\.[a-zA-Z0-9-]+)+$/;
const ANDROID_ID_PATTERN = /^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$/;
const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const POSITIVE_INT_PATTERN = /^[1-9]\d*$/;
const BUILD_NUMBER_PATTERN = /^[0-9]+(\.[0-9]+)*$/;

function readEnv(name: string): string | undefined {
  const value = process.env[name]?.trim();
  return value ? value : undefined;
}

function validateEnv(
  name: string,
  value: string | undefined,
  pattern: RegExp,
  expected: string,
): string | undefined {
  if (value === undefined) return undefined;
  if (!pattern.test(value)) {
    throw new Error(`${name} must be ${expected}.`);
  }
  return value;
}

function parseOptionalBooleanEnv(name: string): boolean | undefined {
  const value = readEnv(name);
  if (value === undefined) return undefined;
  if (value === 'true') return true;
  if (value === 'false') return false;
  throw new Error(`${name} must be "true" or "false".`);
}

export default ({ config }: ConfigContext): ExpoConfig => {
  const owner = readEnv('GLOBE_EXPO_OWNER') ?? readEnv('EXPO_OWNER');
  const projectId = validateEnv(
    'EAS_PROJECT_ID',
    readEnv('GLOBE_EAS_PROJECT_ID') ?? readEnv('EAS_PROJECT_ID'),
    UUID_PATTERN,
    'a UUID (for example from `eas project:info`)',
  );
  const appleTeamId = validateEnv(
    'GLOBE_APPLE_TEAM',
    readEnv('GLOBE_APPLE_TEAM'),
    APPLE_TEAM_PATTERN,
    'a 10-character uppercase alphanumeric Apple Developer Team ID',
  );
  const iosBundleIdentifier =
    validateEnv(
      'GLOBE_IOS_BUNDLE_IDENTIFIER',
      readEnv('GLOBE_IOS_BUNDLE_IDENTIFIER'),
      REVERSE_DNS_PATTERN,
      'a reverse-DNS bundle identifier',
    ) ??
    config.ios?.bundleIdentifier ??
    DEFAULT_BUNDLE_ID;
  const androidPackage =
    validateEnv(
      'GLOBE_ANDROID_PACKAGE',
      readEnv('GLOBE_ANDROID_PACKAGE'),
      ANDROID_ID_PATTERN,
      'an Android application ID with two or more dot-separated names starting with a letter',
    ) ??
    config.android?.package ??
    DEFAULT_BUNDLE_ID;
  const iosBuildNumber = validateEnv(
    'GLOBE_IOS_BUILD_NUMBER',
    readEnv('GLOBE_IOS_BUILD_NUMBER'),
    BUILD_NUMBER_PATTERN,
    'a numeric iOS CFBundleVersion',
  );
  const androidVersionCodeRaw = validateEnv(
    'GLOBE_ANDROID_VERSION_CODE',
    readEnv('GLOBE_ANDROID_VERSION_CODE'),
    POSITIVE_INT_PATTERN,
    'a positive integer Android versionCode',
  );
  const usesNonExemptEncryption = parseOptionalBooleanEnv('GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION');
  if (androidVersionCodeRaw && Number(androidVersionCodeRaw) > 2_100_000_000) {
    throw new Error('GLOBE_ANDROID_VERSION_CODE must not exceed 2100000000.');
  }

  const existingExtra = (config.extra ?? {}) as Record<string, unknown>;
  const existingEas = (existingExtra.eas ?? {}) as Record<string, unknown>;
  const existingBuild = (existingEas.build ?? {}) as Record<string, unknown>;
  const existingExperimental = (existingBuild.experimental ?? {}) as Record<string, unknown>;
  const existingIosExperimental = (existingExperimental.ios ?? {}) as Record<string, unknown>;

  const alertsGroup = `group.${iosBundleIdentifier}.alerts`;

  return {
    ...config,
    name: config.name ?? 'Globe',
    slug: config.slug ?? 'globe',
    ...(owner ? { owner } : {}),
    ios: {
      ...config.ios,
      bundleIdentifier: iosBundleIdentifier,
      ...(appleTeamId ? { appleTeamId } : {}),
      ...(iosBuildNumber ? { buildNumber: iosBuildNumber } : {}),
      ...(usesNonExemptEncryption !== undefined
        ? {
            infoPlist: {
              ...config.ios?.infoPlist,
              ITSAppUsesNonExemptEncryption: usesNonExemptEncryption,
            },
          }
        : {}),
    },
    android: {
      ...config.android,
      package: androidPackage,
      ...(androidVersionCodeRaw ? { versionCode: Number(androidVersionCodeRaw) } : {}),
    },
    extra: {
      ...existingExtra,
      eas: {
        ...existingEas,
        ...(projectId ? { projectId } : {}),
        build: {
          ...existingBuild,
          experimental: {
            ...existingExperimental,
            ios: {
              ...existingIosExperimental,
              // Pre-build declaration so EAS provisions credentials and App Group
              // entitlements for the GlobeAlerts extension target alongside the app.
              appExtensions: [
                {
                  targetName: 'GlobeAlerts',
                  bundleIdentifier: `${iosBundleIdentifier}.alerts`,
                  entitlements: {
                    'com.apple.security.application-groups': [alertsGroup],
                  },
                },
              ],
            },
          },
        },
      },
    },
  };
};
