import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import App from "./App";
import { isTauri } from "./lib/api";
import { useAppState } from "./lib/hooks";
import { LangContext } from "./lib/i18n";
import { SettingsWindow } from "./windows/SettingsWindow";
import { UsageWindow } from "./windows/UsageWindow";
import { Onboarding } from "./windows/Onboarding";
import { Flyout } from "./windows/Flyout";
import { CleanupPanel } from "./windows/CleanupPanel";
import "./index.css";

// The native windows share this bundle and select their view by label.
const label = isTauri() ? getCurrentWindow().label : location.hash.slice(1).split("/")[0] || "main";

// macOS draws Liquid Glass behind the popover; regular windows and other platforms paint their own background.
document.documentElement.dataset.platform = /Mac/.test(navigator.userAgent) ? "macos" : "other";
document.documentElement.dataset.window = ["main", "flyout", "cleanup"].includes(label) ? "popover" : "app";

function Root() {
  const { state, setState, lang } = useAppState();
  let view;
  switch (label) {
    case "settings":
      view = <SettingsWindow state={state} setState={setState} />;
      break;
    case "usage":
      view = <UsageWindow state={state} />;
      break;
    case "onboarding":
      view = <Onboarding state={state} setState={setState} />;
      break;
    case "flyout":
      view = <Flyout state={state} />;
      break;
    default:
      view = <App state={state} setState={setState} />;
  }
  return <LangContext.Provider value={lang}>{view}</LangContext.Provider>;
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {label === "cleanup" ? <CleanupRoot /> : <Root />}
  </StrictMode>,
);

function CleanupRoot() {
  const { lang } = useAppState();
  return <LangContext.Provider value={lang}><CleanupPanel /></LangContext.Provider>;
}
