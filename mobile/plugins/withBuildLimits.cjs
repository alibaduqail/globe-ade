const { AndroidConfig, withGradleProperties } = require("expo/config-plugins");

module.exports = function withBuildLimits(config) {
  return withGradleProperties(config, (config) => {
    const { updateAndroidBuildProperty } = AndroidConfig.BuildProperties;
    updateAndroidBuildProperty(config.modResults, "org.gradle.workers.max", "2");
    updateAndroidBuildProperty(config.modResults, "org.gradle.parallel", "false");
    return config;
  });
};
