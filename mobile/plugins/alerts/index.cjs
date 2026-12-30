// Adds the extension that opens alerts to the iOS project, and the group in
// which the app leaves the key for it. `npx expo prebuild` runs this.

const { cpSync } = require('node:fs');
const { join } = require('node:path');
const {
  withDangerousMod,
  withEntitlementsPlist,
  withXcodeProject,
} = require('expo/config-plugins');

const NAME = 'GlobeAlerts';
const SOURCES = ['NotificationService.swift', 'Alert.swift'];
const OTHERS = ['Info.plist', 'Alerts.entitlements'];
const GROUPS = 'com.apple.security.application-groups';

/** An app group is a Keychain group too, and its name needs no team. */
const group = (config) => `group.${config.ios.bundleIdentifier}.alerts`;

const withGroup = (config) =>
  withEntitlementsPlist(config, (mod) => {
    mod.modResults[GROUPS] = [group(config)];
    // Xcode takes the final push environment from the provisioning profile.
    mod.modResults['aps-environment'] ??= 'development';
    return mod;
  });

const withFiles = (config) =>
  withDangerousMod(config, [
    'ios',
    (mod) => {
      for (const file of [...SOURCES, ...OTHERS]) {
        cpSync(join(__dirname, file), join(mod.modRequest.platformProjectRoot, NAME, file));
      }
      return mod;
    },
  ]);

const withTarget = (config) =>
  withXcodeProject(config, (mod) => {
    const project = mod.modResults;
    // Without these sections, the project can't say that the app needs the extension.
    project.hash.project.objects.PBXTargetDependency ??= {};
    project.hash.project.objects.PBXContainerItemProxy ??= {};
    const lists = project.pbxXCConfigurationList();
    const settings = project.pbxXCBuildConfigurationSection();
    const configurations = (target) =>
      lists[target.buildConfigurationList].buildConfigurations.map(
        ({ value }) => settings[value].buildSettings,
      );
    const app = configurations(project.getFirstTarget().firstTarget);
    const team = process.env.GLOBE_APPLE_TEAM;
    if (team) {
      for (const own of app) {
        Object.assign(own, { DEVELOPMENT_TEAM: team, CODE_SIGN_STYLE: 'Automatic' });
      }
    }
    const existing = project.pbxTargetByName(`"${NAME}"`);
    if (existing) {
      if (team) {
        for (const own of configurations(existing)) {
          Object.assign(own, { DEVELOPMENT_TEAM: team, CODE_SIGN_STYLE: 'Automatic' });
        }
      }
      return mod;
    }
    const developmentTeam = team ?? app[0].DEVELOPMENT_TEAM;
    const id = `${config.ios.bundleIdentifier}.alerts`;
    const target = project.addTarget(NAME, 'app_extension', NAME, id);
    const files = project.addPbxGroup([...SOURCES, ...OTHERS], NAME, NAME);
    project.addToPbxGroup(files.uuid, project.getFirstProject().firstProject.mainGroup);
    project.addBuildPhase(SOURCES, 'PBXSourcesBuildPhase', 'Sources', target.uuid);
    for (const own of configurations(target.pbxNativeTarget)) {
      Object.assign(own, {
        ALERTS_GROUP: group(config),
        CODE_SIGN_ENTITLEMENTS: `${NAME}/Alerts.entitlements`,
        CODE_SIGN_STYLE: 'Automatic',
        CURRENT_PROJECT_VERSION: config.ios.buildNumber ?? '1',
        INFOPLIST_FILE: `${NAME}/Info.plist`,
        // Older ones have no HPKE. They show the general text.
        IPHONEOS_DEPLOYMENT_TARGET: '17.0',
        MARKETING_VERSION: config.version,
        SWIFT_VERSION: '5.0',
        TARGETED_DEVICE_FAMILY: '"1"',
        ...(developmentTeam && { DEVELOPMENT_TEAM: developmentTeam }),
      });
    }
    return mod;
  });

module.exports = (config) => withTarget(withFiles(withGroup(config)));
