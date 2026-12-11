// Settings: API key, microphone, hotkey, paste, ducking, HUD, languages, launch at login, diagnostics and updates.

import { resource, Scroll, signal, Text, View } from "nsh";
import { GemVoice } from "gemvoice-native";
import { parseLanguages } from "./format";
import { fail, inform, prefs, updatePrefs } from "./state";
import { Badge, Btn, Card, Field, Heading, Segmented, Toggle } from "./ui";
import { checkNow, installedVersion } from "./updates";
import { HotkeyCard, MicrophoneCard } from "./widgets";

export function Settings() {
  return (
    <Scroll class="flex-1" contentClass="p-6 gap-4">
      <Heading title="Settings" />
      <KeyCard />
      <View class="flex-row gap-4">
        <View class="flex-1 gap-4">
          <MicrophoneCard />
          <AudioCard />
        </View>
        <View class="flex-1 gap-4">
          <HotkeyCard />
          <PasteCard />
          <GeneralCard />
          <DiagnosticsCard />
          <UpdatesCard />
        </View>
      </View>
    </Scroll>
  );
}

function KeyCard() {
  const info = resource(() => GemVoice.keyInfo());
  const draft = signal("");
  const testing = signal(false);
  const result = signal<{ text: string; ok: boolean } | null>(null);
  const save = () => {
    const key = draft().trim();
    if (!key) return;
    GemVoice.saveKey(key)
      .then((masked) => {
        draft.set("");
        inform(`Saved key ${masked} to the Keychain`);
        info.refetch();
      })
      .catch(fail);
  };
  const test = () => {
    testing.set(true);
    result.set(null);
    GemVoice.testConnection()
      .then((text) => result.set({ text, ok: true }))
      .catch((error: unknown) => result.set({ text: error instanceof Error ? error.message : String(error), ok: false }))
      .finally(() => testing.set(false));
  };
  const source = () => info()?.source ?? null;
  return (
    <Card title="Gemini API key">
      <View class="flex-row items-center gap-2">
        <Text class="font-mono text-sm text-zinc-900 dark:text-zinc-100">{info()?.masked ?? "No key set"}</Text>
        {source() ? (
          <Badge label={source() === "keychain" ? "Keychain" : "GEMINI_API_KEY"} tone="green" />
        ) : (
          <Badge label="Missing" tone="amber" />
        )}
      </View>
      <View class="flex-row items-center gap-2">
        <Field
          testID="api-key"
          value={draft()}
          masked
          placeholder="Paste a new key from aistudio.google.com"
          onChange={draft.set}
          onSubmit={save}
        />
        <Btn label="Save" tone="primary" disabled={draft().trim().length === 0} onPress={save} />
        <Btn
          label="Remove"
          tone="quiet"
          disabled={source() !== "keychain"}
          onPress={() =>
            GemVoice.clearKey()
              .then(() => {
                inform("Removed the key from the Keychain");
                info.refetch();
              })
              .catch(fail)
          }
        />
      </View>
      <View class="flex-row items-center gap-3">
        <Btn label={testing() ? "Testing..." : "Test Connection"} disabled={testing()} onPress={test} />
        {result() ? (
          <Text class={result()?.ok ? "text-sm text-emerald-700 dark:text-emerald-300" : "text-sm text-red-600 dark:text-red-400"}>
            {result()?.text ?? ""}
          </Text>
        ) : null}
      </View>
      <Text class="text-xs text-zinc-500 dark:text-zinc-400">
        The key lives in the macOS Keychain; GEMINI_API_KEY in the environment is used when the Keychain has none.
      </Text>
    </Card>
  );
}

function AudioCard() {
  const p = () => prefs();
  return (
    <Card title="Recording">
      <Toggle
        label="Lower other audio while recording"
        hint="Ducks music and videos so they do not leak into the microphone. Pick how loud they stay."
        checked={p()?.ducking ?? false}
        onChange={(on) => updatePrefs({ ducking: on })}
      />
      <Segmented
        options={[
          { value: 75, label: "75%" },
          { value: 50, label: "50%" },
          { value: 25, label: "25%" },
          { value: 0, label: "Mute" },
        ]}
        value={p()?.duckPercent}
        onChange={(percent) => updatePrefs({ duckPercent: percent })}
      />
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">Silence threshold</Text>
      <Segmented
        options={[
          { value: -60, label: "-60 dB" },
          { value: -50, label: "-50 dB" },
          { value: -45, label: "-45 dB" },
          { value: -40, label: "-40 dB" },
        ]}
        value={p()?.silenceThresholdDbfs}
        onChange={(dbfs) => updatePrefs({ silenceThresholdDbfs: dbfs })}
      />
      <Text class="text-xs text-zinc-500 dark:text-zinc-400">
        Recordings quieter than this are dropped instead of sent, so silence never costs money.
      </Text>
    </Card>
  );
}

function PasteCard() {
  const p = () => prefs();
  return (
    <Card title="Output">
      <Segmented
        options={[
          { value: "paste", label: "Paste into app" },
          { value: "copy_only", label: "Copy only" },
        ]}
        value={p()?.pasteMethod}
        onChange={(method) => updatePrefs({ pasteMethod: method })}
      />
      <Toggle
        label="Restore the clipboard after pasting"
        checked={p()?.restoreClipboard ?? true}
        onChange={(on) => updatePrefs({ restoreClipboard: on })}
      />
      <Toggle
        label="Smart formatting"
        hint="Punctuation, capitals and numbers as written text."
        checked={p()?.smartFormatting ?? true}
        onChange={(on) => updatePrefs({ smartFormatting: on })}
      />
    </Card>
  );
}

function GeneralCard() {
  const p = () => prefs();
  const login = resource(() => GemVoice.launchAtLogin(), { initialValue: false });
  const languages = signal((prefs()?.languageCodes ?? []).join(", "));
  const saveLanguages = () => {
    updatePrefs({ languageCodes: parseLanguages(languages()) });
    inform("Saved languages");
  };
  return (
    <Card title="General">
      <Toggle
        label="Launch at login"
        checked={login()}
        onChange={(on) =>
          GemVoice.setLaunchAtLogin(on)
            .then(() => {
              updatePrefs({ launchAtLogin: on });
              login.refetch();
            })
            .catch(fail)
        }
      />
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">Recording pill</Text>
      <Text class="text-xs text-zinc-500 dark:text-zinc-400">
        Floats on the display under the pointer while recording and transcribing; Pointer keeps it just below the pointer.
      </Text>
      <Segmented
        options={[
          { value: "top", label: "Top" },
          { value: "bottom", label: "Bottom" },
          { value: "pointer", label: "Pointer" },
          { value: "hidden", label: "Off" },
        ]}
        value={p()?.hudPosition}
        onChange={(position) => updatePrefs({ hudPosition: position })}
      />
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">Languages hint</Text>
      <View class="flex-row items-center gap-2">
        <Field value={languages()} placeholder="vi, en (empty: detect)" onChange={languages.set} onSubmit={saveLanguages} />
        <Btn label="Save" onPress={saveLanguages} />
      </View>
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">History kept</Text>
      <Segmented
        options={[
          { value: 100, label: "100" },
          { value: 500, label: "500" },
          { value: 2000, label: "2000" },
        ]}
        value={p()?.historyLimit}
        onChange={(limit) => updatePrefs({ historyLimit: limit })}
      />
    </Card>
  );
}

function DiagnosticsCard() {
  const p = () => prefs();
  const folder = resource(() => Promise.resolve(GemVoice.logFolder()), { initialValue: "" });
  return (
    <Card title="Diagnostics">
      <Toggle
        label="Write debug logs"
        hint="Timings, audio levels, error codes and paste results. Never your API key, transcripts or typed text."
        checked={p()?.debugLogging ?? true}
        onChange={(on) => updatePrefs({ debugLogging: on })}
      />
      <Text class="font-mono text-xs text-zinc-500 dark:text-zinc-400">{folder()}</Text>
      <View class="flex-row">
        <Btn label="Open Log Folder" onPress={() => GemVoice.openLogFolder().catch(fail)} />
      </View>
    </Card>
  );
}

function UpdatesCard() {
  const version = installedVersion();
  return (
    <Card title="Updates">
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">
        {version ? `GemVoice ${version}` : "Development build (updates only apply to the installed app)"}
      </Text>
      <Text class="text-xs text-zinc-500 dark:text-zinc-400">
        GemVoice checks GitHub Releases at startup. Updates are signed and verified before they install.
      </Text>
      <View class="flex-row">
        <Btn label="Check for Updates..." onPress={checkNow} />
      </View>
    </Card>
  );
}
