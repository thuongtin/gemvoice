// GemVoice: the main window with its sidebar, the menu bar item and the recording pill.

import { computed, effect, mount, resource, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { Application, Tray, Window } from "nsh/desktop";
import { GemVoice } from "gemvoice-native";
import icon from "./src/tray.svg";
import { History } from "./src/History";
import { Home } from "./src/Home";
import { Hud } from "./src/Hud";
import { Settings } from "./src/Settings";
import { TranscribeFile } from "./src/TranscribeFile";
import { Vocabulary } from "./src/Vocabulary";
import { errorText } from "./src/format";
import { ICONS, NAV_ICONS } from "./src/icons";
import {
  attempt,
  canCancel,
  connect,
  historyHealth,
  keyRevision,
  launchAtLogin,
  notice,
  page,
  phaseTitle,
  prefs,
  refreshLaunchAtLogin,
  status,
  suggestions,
  toggleLaunchAtLogin,
  type Page,
} from "./src/state";
import { Btn, Dot, Icon } from "./src/ui";
import { IS_WINDOWS, KEY_STORE_SHORT } from "./src/platformText";
import { checkNow, checkQuietly, installedVersion } from "./src/updates";

const PAGES: readonly { id: Page; title: string }[] = [
  { id: "home", title: "Home" },
  { id: "history", title: "History" },
  { id: "vocabulary", title: "Vocabulary" },
  { id: "file", title: "Transcribe File" },
  { id: "settings", title: "Settings" },
];

function App() {
  connect();
  checkQuietly();
  refreshLaunchAtLogin();
  // Opened as a login item, GemVoice starts in the menu bar alone.
  const shown = signal(!GemVoice.launchedAtLogin());
  const show = (target?: Page) => {
    if (target) page.set(target);
    shown.set(true);
    Window.get("main")?.focus();
    refreshLaunchAtLogin();
  };
  const quitting = signal(false);
  const quitError = signal<string | null>(null);
  const quit = async () => {
    if (quitting()) return;
    quitting.set(true);
    try {
      await GemVoice.prepareHistoryQuit();
      Application.quit();
    } catch (error) {
      quitError.set(errorText(error));
      show();
    } finally {
      quitting.set(false);
    }
  };
  // Closing the window also ends a microphone test and a shortcut capture,
  // which would otherwise go on with no control left to stop them.
  const hide = () => {
    shown.set(false);
    GemVoice.captureHotkey(false);
    GemVoice.setMonitor(false);
  };
  // The Dock icon goes with the window: without it GemVoice lives in the
  // menu bar, as it does after Command-Q.
  effect(() => {
    GemVoice.setDockIconVisible(shown()).catch(() => {});
  });
  // Command-Q (and the app menu's Quit) closes the window instead of
  // quitting, so the hotkey keeps working; Quit GemVoice in the menu bar
  // item quits for real. Logging out and shutting down still quit. Cancelling
  // the request answers a script's quit at once (it would wait 110 s).
  Application.on("quitRequest", () => {
    hide();
    Application.cancelQuitRequest();
  });
  // Opening the app again (Dock, Finder, Spotlight) brings the window back.
  Application.on("reopen", () => show());
  // On Windows a second GemVoice.exe exits before it starts anything and
  // asks this one to show its window instead.
  if (IS_WINDOWS) {
    void (async () => {
      while (await GemVoice.nextShowRequest()) show();
    })();
    // The installer asks before it replaces the program: quit as the tray's Quit does.
    void (async () => {
      while (await GemVoice.nextQuitRequest()) await quit();
    })();
  }
  const phase = computed(() => status().phase);
  effect(() => {
    const current = phase();
    const historyFailed = historyHealth().failed;
    Tray.set({
      icon,
      tooltip: historyFailed ? "GemVoice: History save failed" : `GemVoice: ${phaseTitle(current)}`,
      onClick: () => show(),
      menu: [
        { label: phaseTitle(current), disabled: true },
        historyFailed ? { label: "History save failed", onSelect: () => show("history") } : null,
        {
          label: current === "recording" ? "Stop and transcribe" : "Start dictation",
          disabled: current === "transcribing" || current === "pasting",
          onSelect: () => GemVoice.toggleDictation(),
        },
        canCancel() ? { label: "Cancel", onSelect: () => GemVoice.cancelDictation() } : null,
        // Windows types into the field that has the focus, which the tray menu has just taken.
        IS_WINDOWS ? null : { label: "Paste last transcript", onSelect: () => attempt(() => GemVoice.pasteLast()) },
        { type: "separator" },
        { label: "Open GemVoice", onSelect: () => show() },
        { label: "Transcribe File...", onSelect: () => show("file") },
        { label: "Settings...", onSelect: () => show("settings") },
        { label: "Check for Updates...", onSelect: () => checkNow() },
        { type: "separator" },
        { label: "Launch at Login", checked: launchAtLogin(), onSelect: toggleLaunchAtLogin },
        { label: "Quit GemVoice", disabled: quitting(), onSelect: () => void quit() },
      ],
    });
  });
  return (
    <>
      <Window
        id="main"
        title="GemVoice"
        open={shown()}
        defaultSize={{ width: 1000, height: 700 }}
        minSize={{ width: 760, height: 520 }}
        titleBar={{ style: "hidden", height: 44 }}
        closeOnPress={false}
        onClosePress={hide}
      >
        <View class="flex-1 flex-row bg-ground">
          <Sidebar />
          <View class="flex-1">
            <View class="h-10" desktop={{ windowDrag: true }} />
            <Notice />
            {historyHealth().failed ? (
              <Text class="border-b border-danger-line bg-danger-bg px-10 py-2 text-sm text-danger">
                Could not save History to disk. Unsaved changes are still in memory.
              </Text>
            ) : null}
            {quitError() ? (
              <View class="gap-2 border-b border-danger-line bg-danger-bg px-10 py-2">
                <Text class="text-sm text-danger">{quitError()} Quit anyway may lose unsaved changes.</Text>
                <View class="flex-row gap-2">
                  <Btn label="Retry and quit" disabled={quitting()} onPress={() => void quit()} />
                  <Btn label="Stay open" tone="quiet" disabled={quitting()} onPress={() => quitError.set(null)} />
                  <Btn label="Quit anyway" tone="danger" disabled={quitting()} onPress={() => Application.quit()} />
                </View>
              </View>
            ) : null}
            <Content />
          </View>
        </View>
      </Window>
      <Hud />
    </>
  );
}

function Sidebar() {
  const local = () => prefs()?.tinyAsr ?? false;
  const key = resource(() => local() ? -1 : keyRevision(), () => local() ? Promise.resolve(null) : GemVoice.keyInfo());
  const listening = () => status().keyTapActive;
  const keySource = () => key()?.source ?? null;
  return (
    <View class="w-[220px] gap-7 border-r border-line bg-rail px-4 pt-14 pb-6" desktop={{ windowDrag: true }}>
      <View class="flex-row items-center gap-2.5 px-2">
        <Icon src={ICONS.logo} />
        <Text class="text-lg font-semibold tracking-tight text-ink">
          GemVoice
        </Text>
      </View>
      <View class="gap-1">
        {PAGES.map((item) => (
          <Button
            testID={`nav-${item.id}`}
            selected={page() === item.id}
            onPress={() => page.set(item.id)}
            class="h-10 flex-row items-center gap-3 rounded-lg px-3 hover:bg-chip/60 selected:bg-teal-bg"
          >
            <Icon src={page() === item.id ? NAV_ICONS[item.id].on : NAV_ICONS[item.id].idle} />
            <Text class={page() === item.id ? "text-sm font-medium text-white" : "text-sm text-chip-ink"}>
              {item.title}
            </Text>
            {item.id === "vocabulary" && suggestions().length > 0 ? (
              <Text testID="suggestion-count" class="rounded-md bg-teal-bg px-1.5 text-xs font-semibold text-teal-ink">
                {`${suggestions().length}`}
              </Text>
            ) : null}
          </Button>
        ))}
      </View>
      <View class="flex-1" />
      <View testID="status-card" class="gap-2.5 rounded-[10px] border border-line bg-rail-box p-3.5">
        <StatusLine
          ok={listening()}
          text={
            status().phase !== "idle"
              ? phaseTitle(status().phase)
              : listening()
                ? `Listening for ${status().hotkeyLabel}`
                : "Hotkey listener off"
          }
          tone={status().phase === "recording" ? "rec" : undefined}
        />
        <StatusLine
          ok={local() || keySource() !== null}
          text={
            local() ? "TinyASR on device" : keySource() === "keychain"
              ? `Gemini key in ${KEY_STORE_SHORT}`
              : keySource()
                ? "Gemini key from environment"
                : "No Gemini key"
          }
        />
        <Text class="text-xs text-ink-3">{installedVersion() ? `Version ${installedVersion()}` : "Development build"}</Text>
      </View>
    </View>
  );
}

// A long line ("Gemini key in Credential Manager", large text scaling) wraps inside the card; the
// dot stays with its first line.
function StatusLine(props: { ok: boolean; text: string; tone?: "rec" }) {
  return (
    <View class="flex-row items-start gap-2">
      <View class="h-5 justify-center">
        <Dot tone={props.tone ?? (props.ok ? "gem" : "amber")} />
      </View>
      <Text testID="status-line" class="flex-1 text-[13px] leading-normal text-ink">
        {props.text}
      </Text>
    </View>
  );
}

function Notice() {
  return (
    <If when={notice()}>
      {(n) => (
        <View
          class={
            n().error
              ? "flex-row items-center gap-2 border-b border-danger-line bg-danger-bg px-10 py-2"
              : "flex-row items-center gap-2 border-b border-line bg-teal-bg px-10 py-2"
          }
        >
          <Text class={n().error ? "flex-1 text-sm text-danger" : "flex-1 text-sm text-teal-ink"}>{n().text}</Text>
          <Button onPress={() => notice.set(null)} class="rounded-md px-2 py-0.5 hover:bg-white/10">
            <Text class="text-sm text-chip-ink">Dismiss</Text>
          </Button>
        </View>
      )}
    </If>
  );
}

function Content() {
  const current = computed(() => page());
  return (
    <>
      {current() === "home" ? <Home /> : null}
      {current() === "history" ? <History /> : null}
      {current() === "vocabulary" ? <Vocabulary /> : null}
      {current() === "file" ? <TranscribeFile /> : null}
      {current() === "settings" ? <Settings /> : null}
    </>
  );
}

// Quitting while recording must bring ducked volume back: the engine is a
// static that is never dropped, so it is stopped here.
Application.on("quit", () => GemVoice.shutdown());
// Closing the window hides it; only Quit GemVoice in the tray or menu bar menu quits (Windows would
// otherwise quit with its last window).
Application.setQuitMode("explicit");

mount(App);
