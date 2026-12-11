// GemVoice: the main window with its sidebar, the menu bar item and the recording pill.

import { computed, effect, mount, signal, Text, View } from "nsh";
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
import { attempt, connect, isBusy, notice, page, phaseTitle, status, type Page } from "./src/state";
import { checkNow, checkQuietly } from "./src/updates";

const PAGES: readonly { id: Page; title: string; glyph: string }[] = [
  { id: "home", title: "Home", glyph: "⌂" },
  { id: "history", title: "History", glyph: "⧖" },
  { id: "vocabulary", title: "Vocabulary", glyph: "Aa" },
  { id: "file", title: "Transcribe File", glyph: "♫" },
  { id: "settings", title: "Settings", glyph: "⚙" },
];

function App() {
  connect();
  checkQuietly();
  const shown = signal(true);
  const show = (target?: Page) => {
    if (target) page.set(target);
    shown.set(true);
    Window.get("main")?.focus();
  };
  const phase = computed(() => status().phase);
  effect(() => {
    const current = phase();
    Tray.set({
      icon,
      tooltip: `GemVoice: ${phaseTitle(current)}`,
      onClick: () => show(),
      menu: [
        { label: phaseTitle(current), disabled: true },
        {
          label: current === "recording" ? "Stop and transcribe" : "Start dictation",
          disabled: current === "transcribing" || current === "pasting",
          onSelect: () => GemVoice.toggleDictation(),
        },
        isBusy(current) ? { label: "Cancel", onSelect: () => GemVoice.cancelDictation() } : null,
        { label: "Paste last transcript", onSelect: () => attempt(() => GemVoice.pasteLast()) },
        { type: "separator" },
        { label: "Open GemVoice", onSelect: () => show() },
        { label: "Transcribe File...", onSelect: () => show("file") },
        { label: "Settings...", onSelect: () => show("settings") },
        { label: "Check for Updates...", onSelect: () => checkNow() },
        { type: "separator" },
        { role: "quit" },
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
        closeOnPress={false}
        onClosePress={() => shown.set(false)}
      >
        <View class="flex-1 flex-row bg-zinc-50 dark:bg-zinc-900">
          <Sidebar />
          <View class="flex-1">
            <Notice />
            <Content />
          </View>
        </View>
      </Window>
      <Hud />
    </>
  );
}

function Sidebar() {
  return (
    <View class="w-52 gap-1 border-r border-zinc-200 bg-zinc-100 p-3 dark:border-zinc-800 dark:bg-zinc-950">
      <View class="mb-3 flex-row items-center gap-2 px-2 pt-2">
        <View class="h-7 w-7 items-center justify-center rounded-lg bg-violet-600">
          <Text class="text-sm font-bold text-white">G</Text>
        </View>
        <Text class="text-base font-semibold text-zinc-900 dark:text-zinc-100">GemVoice</Text>
      </View>
      {PAGES.map((item) => (
        <Button
          testID={`nav-${item.id}`}
          selected={page() === item.id}
          onPress={() => page.set(item.id)}
          class="flex-row items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-zinc-200 selected:bg-white selected:shadow-sm dark:hover:bg-zinc-800 dark:selected:bg-zinc-800"
        >
          <Text class="w-5 text-center text-sm text-zinc-500 dark:text-zinc-400">{item.glyph}</Text>
          <Text class="text-sm text-zinc-900 dark:text-zinc-100">{item.title}</Text>
        </Button>
      ))}
      <View class="flex-1" />
      <View class="flex-row items-center gap-2 px-2 pb-1">
        <View
          class={
            status().phase === "recording"
              ? "h-2 w-2 rounded-full bg-red-500"
              : status().phase === "error"
                ? "h-2 w-2 rounded-full bg-amber-500"
                : "h-2 w-2 rounded-full bg-emerald-500"
          }
        />
        <Text class="text-xs text-zinc-500 dark:text-zinc-400">{phaseTitle(status().phase)}</Text>
      </View>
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
              ? "flex-row items-center gap-2 bg-red-50 px-6 py-2 dark:bg-red-950"
              : "flex-row items-center gap-2 bg-violet-50 px-6 py-2 dark:bg-violet-950"
          }
        >
          <Text
            class={
              n().error
                ? "flex-1 text-sm text-red-700 dark:text-red-300"
                : "flex-1 text-sm text-violet-800 dark:text-violet-200"
            }
          >
            {n().text}
          </Text>
          <Button onPress={() => notice.set(null)} class="rounded px-2 py-0.5 hover:bg-black/5">
            <Text class="text-sm text-zinc-600 dark:text-zinc-300">Dismiss</Text>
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

mount(App);
