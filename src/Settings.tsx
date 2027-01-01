// Settings: API key, hotkey, microphone, recording, the recording pill, output, general, phones and,
// at the bottom, the version with diagnostics and updates.

import { resource, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { GemVoice, type Prefs } from "gemvoice-native";
import { parseLanguages } from "./format";
import {
  fail,
  inform,
  keyChanged,
  keyRevision,
  launchAtLogin,
  launchAtLoginBlocked,
  prefs,
  refreshLaunchAtLogin,
  setLaunchAtLogin,
  updatePrefs,
} from "./state";
import { Badge, Btn, Card, Field, Heading, Segmented, Toggle } from "./ui";
import { IS_WINDOWS, KEY_STORE, KEY_STORE_SHORT, WINDOWS_OUTPUT } from "./platformText";
import { EngineCard, EngineChoice } from "./TinyASR";
import { PhonesCard } from "./Phones";
import { checkNow, installedVersion } from "./updates";
import { HotkeyCard, MicrophoneCard } from "./widgets";

export function Settings() {
  return (
    <Scroll class="flex-1" contentClass="px-10 pt-2 pb-10 gap-5">
      <Heading title="Settings" subtitle="Changes save as you make them.">
        {!prefs()?.tinyAsr ? <EngineChoice /> : null}
      </Heading>
      {prefs()?.tinyAsr ? <EngineCard /> : <KeyCard />}
      <View class="flex-row flex-wrap gap-5">
        <View class="gap-5" style={{ flexGrow: 1, flexShrink: 1, flexBasis: 380 }}>
          <HotkeyCard />
          <MicrophoneCard />
          <AudioCard />
        </View>
        <View class="gap-5" style={{ flexGrow: 1, flexShrink: 1, flexBasis: 380 }}>
          <PillCard />
          <PasteCard />
          <GeneralCard />
        </View>
      </View>
      <PhonesCard />
      <ContextCard />
      <AboutCard />
    </Scroll>
  );
}

function KeyCard() {
  const info = resource(keyRevision, () => GemVoice.keyInfo());
  const draft = signal("");
  const testing = signal(false);
  const result = signal<{ text: string; ok: boolean } | null>(null);
  const save = () => {
    const key = draft().trim();
    if (!key) return;
    GemVoice.saveKey(key)
      .then((masked) => {
        draft.set("");
        inform(`Saved key ${masked} to the ${KEY_STORE_SHORT}`);
        keyChanged();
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
      <View class="flex-row flex-wrap items-center gap-2.5">
        <View class="rounded-lg bg-well px-3 py-1.5">
          <Text class="font-mono text-sm text-ink-soft">{info()?.masked ?? "No key set"}</Text>
        </View>
        {source() ? (
          <Badge label={source() === "keychain" ? KEY_STORE_SHORT : "GEMINI_API_KEY"} tone="teal" />
        ) : (
          <Badge label="Missing" tone="amber" />
        )}
      </View>
      <View class="flex-row flex-wrap items-center gap-2.5">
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
          tone="outline"
          disabled={source() !== "keychain"}
          onPress={() =>
            GemVoice.clearKey()
              .then(() => {
                inform(`Removed the key from the ${KEY_STORE_SHORT}`);
                keyChanged();
              })
              .catch(fail)
          }
        />
        <Btn label={testing() ? "Testing..." : "Test Connection"} disabled={testing()} onPress={test} />
      </View>
      {result() ? (
        <Text class={`text-sm ${result()?.ok ? "text-teal-ink" : "text-danger"}`}>{result()?.text ?? ""}</Text>
      ) : null}
      <Text class="text-xs leading-normal text-ink-3">
        The key lives in the {KEY_STORE}; GEMINI_API_KEY in the environment is used when it has none.
      </Text>
    </Card>
  );
}

function AudioCard() {
  const p = () => prefs();
  return (
    <Card title="Recording">
      <Text class="text-sm font-medium text-ink">Dictation mode</Text>
      <Segmented
        fill
        options={[
          { value: "live", label: "Live (real-time HUD)" },
          { value: "batch", label: "Batch (compact waveform)" },
        ]}
        value={p()?.dictationMode ?? "batch"}
        onChange={(mode) => updatePrefs({ dictationMode: mode })}
      />
      <Text class="text-xs leading-normal text-ink-3">
        {p()?.tinyAsr
          ? "Live shows words as you speak. Short clips or a stopped preview may show only the final text. TinyASR always processes the full recording locally."
          : "Live streams while you speak and shows the words on the pill, at about twice the price per minute; it falls back to Batch when the stream fails. Transcribe File always uses Batch."}
      </Text>
      <Toggle
        label="Lower other audio while recording"
        hint="Music and videos stay quiet so they do not leak into the microphone."
        checked={p()?.ducking ?? false}
        onChange={(on) => updatePrefs({ ducking: on })}
      />
      <Segmented
        fill
        options={[
          { value: 75, label: "75%" },
          { value: 50, label: "50%" },
          { value: 25, label: "25%" },
          { value: 0, label: "Mute" },
        ]}
        value={p()?.duckPercent}
        onChange={(percent) => updatePrefs({ duckPercent: percent })}
      />
      <Text class="mt-1 text-sm font-medium text-ink">Silence threshold</Text>
      <Segmented
        fill
        options={[
          { value: -60, label: "-60 dB" },
          { value: -50, label: "-50 dB" },
          { value: -45, label: "-45 dB" },
          { value: -40, label: "-40 dB" },
        ]}
        value={p()?.silenceThresholdDbfs}
        onChange={(dbfs) => updatePrefs({ silenceThresholdDbfs: dbfs })}
      />
      <Text class="text-xs leading-normal text-ink-3">
        Recordings quieter than this are dropped instead of sent, so silence never costs money.
      </Text>
    </Card>
  );
}

type PillPlace = Prefs["hudPosition"];

const PLACES: { value: PillPlace; label: string }[] = [
  { value: "top", label: "Top" },
  { value: "bottom", label: "Bottom" },
  { value: "pointer", label: "Pointer" },
  { value: "hidden", label: "Off" },
];

/** Where the recording pill floats, picked from four small screens. */
function PillCard() {
  return (
    <Card title="Recording pill">
      <Text class="text-xs leading-normal text-ink-3">
        Where the pill floats while you record and transcribe. Pointer keeps it just below the pointer.
      </Text>
      <View class="flex-row gap-2.5">
        {PLACES.map((place) => (
          <PlaceTile place={place.value} label={place.label} />
        ))}
      </View>
    </Card>
  );
}

function PlaceTile(props: { place: PillPlace; label: string }) {
  const selected = () => prefs()?.hudPosition === props.place;
  return (
    <Button
      accessibilityLabel={props.label}
      selected={selected()}
      onPress={() => updatePrefs({ hudPosition: props.place })}
      class="flex-1 gap-2 rounded-xl border-2 border-transparent bg-well p-2 hover:bg-chip selected:border-gem"
    >
      <View class="relative overflow-hidden rounded-md bg-line" style={{ aspectRatio: 1.6 }}>
        {props.place === "hidden" ? null : <MiniPill place={props.place} />}
        {props.place === "pointer" ? (
          <View class="absolute h-1.5 w-1.5 rounded-full bg-ink" style={{ left: "47%", top: "34%" }} />
        ) : null}
      </View>
      <Text class={`text-center text-xs font-medium ${selected() ? "text-white" : "text-ink-2"}`}>{props.label}</Text>
    </Button>
  );
}

function MiniPill(props: { place: PillPlace }) {
  const top = props.place === "top" ? "10%" : props.place === "pointer" ? "48%" : "76%";
  return (
    <View
      class="absolute rounded-full border border-pick bg-hud"
      style={{ width: "34%", height: "14%", left: "33%", top }}
    />
  );
}

function PasteCard() {
  const p = () => prefs();
  return (
    <Card title="Output">
      <Segmented
        fill
        options={[
          { value: "paste", label: IS_WINDOWS ? "Insert into app" : "Paste into app" },
          { value: "copy_only", label: IS_WINDOWS ? "History only" : "Copy only" },
        ]}
        value={p()?.pasteMethod}
        onChange={(method) => updatePrefs({ pasteMethod: method })}
      />
      {IS_WINDOWS ? (
        <View class="gap-1">
          <Text class="text-xs leading-normal text-ink-3">{WINDOWS_OUTPUT.direct}</Text>
          <Text class="text-xs leading-normal text-ink-3">{WINDOWS_OUTPUT.paste}</Text>
        </View>
      ) : (
        <Toggle
          label="Restore the clipboard after pasting"
          hint="Automatic paste needs Accessibility. If macOS asks for Post Events access, allow it for GemVoice too."
          checked={p()?.restoreClipboard ?? true}
          onChange={(on) => updatePrefs({ restoreClipboard: on })}
        />
      )}
      <Toggle
        label="Smart formatting"
        hint="Punctuation, capitals and numbers as written text."
        checked={p()?.smartFormatting ?? true}
        onChange={(on) => updatePrefs({ smartFormatting: on })}
      />
    </Card>
  );
}

function ContextCard() {
  const draft = signal("");
  const mode = signal("on");
  const rules = () => prefs()?.smartRules ?? [];
  const recent = () => {
    prefs();
    return GemVoice.recentApp();
  };
  const remove = (target: string) => rules().filter((rule) => rule.target !== target);
  const save = () => {
    const target = GemVoice.ruleTarget(draft());
    if (!target) return fail("Use a bundle ID, an .exe name or a listed category (up to 128 characters).");
    const others = remove(target);
    if (others.length >= 50) return fail("Remove a rule before adding another. The limit is 50.");
    updatePrefs({ smartRules: [{ target, enabled: mode() === "on" }, ...others] });
    draft.set("");
  };
  return (
    <Card title="Dictation context">
      {prefs()?.tinyAsr ? (
        <Text class="text-sm text-ink-2">TinyASR favors your enabled terms and applies all local replacements. Field hints and formatting rules apply to Gemini only.</Text>
      ) : null}
      <Toggle
        label="Use surrounding text context"
        hint="Extract up to 32 technical terms and names before the cursor as vocabulary hints in Batch, including when Live falls back to Batch. Full field text never leaves your device or logs."
        checked={prefs()?.fieldContextEnabled ?? true}
        onChange={(on) => updatePrefs({ fieldContextEnabled: on })}
      />
      <Toggle
        label="Learn vocabulary from edits"
        hint="Check the pasted field locally for up to 60 seconds. Suggestions stay in this session until you add them. Edits are never logged."
        checked={prefs()?.autoLearnVocabulary ?? true}
        onChange={(on) => updatePrefs({ autoLearnVocabulary: on })}
      />
      <Text class="text-sm font-medium text-ink">Smart formatting by app</Text>
      <Text class="text-xs text-ink-3">An app rule overrides its category. Otherwise the global setting applies.</Text>
      <View class="flex-row flex-wrap gap-2">
        {["Email", "Chat", "Code", "Docs"].map((label) => (
          <Btn label={label} tone="quiet" onPress={() => draft.set(`category:${label.toLowerCase()}`)} />
        ))}
        <Btn label="Use recent app" disabled={!recent()} onPress={() => draft.set(recent() ?? "")} />
      </View>
      <View class="flex-row flex-wrap items-center gap-2">
        <Field testID="rule-target" value={draft()} onChange={draft.set} onSubmit={save}
          placeholder={IS_WINDOWS ? "App name, like Code.exe" : "Bundle ID, like com.apple.mail"} />
        <Segmented options={[{ value: "on", label: "On" }, { value: "off", label: "Off" }]}
          value={mode()} onChange={(value) => mode.set(value)} />
        <Btn label="Save rule" disabled={!draft().trim()} onPress={save} />
      </View>
      <Each of={rules()} key={(rule) => rule.target}>
        {(rule) => (
          <View class="flex-row items-center gap-3">
            <Text class="flex-1 text-sm text-ink">{rule().target}</Text>
            <Badge label={rule().enabled ? "On" : "Off"} />
            <Btn label="Remove rule" tone="quiet" onPress={() => updatePrefs({ smartRules: remove(rule().target) })} />
          </View>
        )}
      </Each>
    </Card>
  );
}

function GeneralCard() {
  const p = () => prefs();
  refreshLaunchAtLogin();
  const languages = signal((prefs()?.languageCodes ?? []).join(", "));
  const saveLanguages = () => {
    updatePrefs({ languageCodes: parseLanguages(languages()) });
    inform("Saved languages");
  };
  return (
    <Card title="General">
      <Text class="text-sm font-medium text-ink">{p()?.tinyAsr ? "Gemini file language hints" : "Languages hint"}</Text>
      <View class="flex-row items-center gap-2.5">
        <Field value={languages()} placeholder="vi, en (empty: detect)" onChange={languages.set} onSubmit={saveLanguages} />
        <Btn label="Save" onPress={saveLanguages} />
      </View>
      <Text class="mt-1 text-sm font-medium text-ink">History kept</Text>
      <Segmented
        fill
        options={[
          { value: 100, label: "100" },
          { value: 500, label: "500" },
          { value: 2000, label: "2000" },
        ]}
        value={p()?.historyLimit}
        onChange={(limit) => updatePrefs({ historyLimit: limit })}
      />
      <Toggle
        label="Launch at login"
        checked={launchAtLogin()}
        onChange={setLaunchAtLogin}
      />
      {IS_WINDOWS && launchAtLoginBlocked() ? (
        <View class="flex-row flex-wrap items-center gap-2.5">
          <Text class="flex-1 text-xs leading-normal text-amber-ink">
            Turned off in Windows Startup apps, so Windows skips GemVoice at login. Turn it on there.
          </Text>
          <Btn label="Open Startup apps" tone="quiet" onPress={() => GemVoice.openPermission("startup_apps").catch(fail)} />
        </View>
      ) : null}
    </Card>
  );
}

/** The version, debug logs and updates. */
function AboutCard() {
  const p = () => prefs();
  const version = installedVersion();
  const folder = resource(() => Promise.resolve(GemVoice.logFolder()), { initialValue: "" });
  return (
    <Card>
      <View class="flex-row flex-wrap items-center gap-5">
        <View class="gap-1.5" style={{ flexGrow: 1, flexShrink: 1, flexBasis: 360 }}>
          <Text class="text-[17px] font-semibold text-ink">
            {version ? `GemVoice ${version}` : "GemVoice development build"}
          </Text>
          <Text class="text-xs leading-normal text-ink-3">
            {version
              ? "Checks GitHub Releases at startup. Updates are signed and verified before they install."
              : "Updates only apply to the installed app."}{" "}
            Debug logs never hold your key or transcripts.
          </Text>
        </View>
        <View class="flex-row gap-2.5">
          <Btn label="Open Log Folder" tone="quiet" onPress={() => GemVoice.openLogFolder().catch(fail)} />
          <Btn label="Check for Updates..." onPress={checkNow} />
        </View>
      </View>
      <View class="border-t border-line pt-2">
        <Toggle
          label="Write debug logs"
          hint="Timings, audio levels, error codes and paste results. Never your API key, transcripts or typed text."
          checked={p()?.debugLogging ?? true}
          onChange={(on) => updatePrefs({ debugLogging: on })}
        />
        <Text class="select-text font-mono text-xs text-ink-3">{folder()}</Text>
      </View>
    </Card>
  );
}
