export function mobileVersionFields(version) {
  const [marketingVersion, prerelease] = version.split('-');
  const rcBuild = prerelease?.startsWith('rc.') ? prerelease.slice(3) : undefined;
  if (rcBuild !== undefined && !/^[1-9]\d{0,3}$/.test(rcBuild)) {
    throw new Error(`RC ordinal ${rcBuild} cannot be used as the iOS build number`);
  }
  return [
    { file: 'apps/mobile-ios/project.yml', key: 'MARKETING_VERSION',
      pattern: /^(\s*MARKETING_VERSION: ")([^"]+)(")$/gm, expected: marketingVersion },
    // Apple keeps the three-part marketing version and the build number separate.
    { file: 'apps/mobile-ios/project.yml', key: 'CURRENT_PROJECT_VERSION',
      pattern: /^(\s*CURRENT_PROJECT_VERSION: ")([1-9]\d{0,3})(")$/gm, expected: rcBuild },
    { file: 'apps/mobile-android/app/build.gradle.kts', key: 'versionName',
      pattern: /^(\s*versionName = ")([^"]+)(")$/gm, expected: version },
    // Android's install counter is independent of the SemVer prerelease ordinal.
    { file: 'apps/mobile-android/app/build.gradle.kts', key: 'versionCode',
      pattern: /^(\s*versionCode = )([1-9]\d*)()$/gm, max: 2_100_000_000 },
  ];
}
