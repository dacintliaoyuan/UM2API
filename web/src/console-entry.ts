import "./fonts.css";
import "./console-fonts.css";
import "./shell/tokens.css";
import "./shell/shell.css";
import { initAppearance } from "./shell/appearance";
import { BUILD_ROLE, RoleGate, installRoleGate } from "./console/role-gate";

/** Cloud console boot (local web console retired; desktop app is the local UI).
 *  The role gate is installed before any console code runs, so no write can
 *  leave the page before the backend's cloud role is confirmed. */
const stage = document.querySelector<HTMLElement>("#stage")!;
stage.classList.add("console-stage");
document.documentElement.dataset.consoleRole = BUILD_ROLE;
const gate = new RoleGate(BUILD_ROLE);
installRoleGate(gate);
initAppearance(stage);

void import("./cloud/cloud-console").then(({ mountCloudConsole }) =>
  mountCloudConsole(stage, gate)
);
