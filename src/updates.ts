// Self update through nsh's updater: the signed `latest.json` of the newest
// GitHub release of thuongtin/gemvoice (`nsh.json` "updater"). Development
// runs and tests have no updater, so these calls do nothing there.

import { promptForUpdate, shellInfo } from "nsh/updater";

/** Background check at startup: silent unless a newer version exists. */
export function checkQuietly(): void {
  void promptForUpdate({ quiet: true });
}

/** The user asked ("Check for Updates..."): every outcome is shown. */
export function checkNow(): void {
  void promptForUpdate({ quiet: false });
}

/** The installed version, e.g. "0.2.0 (2)", or null in a development run. */
export function installedVersion(): string | null {
  const info = shellInfo();
  if (!info.version) return null;
  return info.build == null ? info.version : `${info.version} (${info.build})`;
}
