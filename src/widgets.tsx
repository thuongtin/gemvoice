// Cards used on more than one page: microphone, hotkey and permissions.

import { resource, Text, View } from "nsh";
import { GemVoice, type Mic } from "gemvoice-native";
import { decibels, meterPercent, accessLabel } from "./format";
import { attempt, fail, prefs, status, updatePrefs } from "./state";
import { Badge, Btn, Card, Meter, Segmented } from "./ui";

/** The input chooser with a live level meter. */
export function MicrophoneCard() {
  const microphones = resource<Mic[]>(() => GemVoice.microphones(), { initialValue: [] });
  const selected = () => prefs()?.microphone ?? null;
  const choose = (id: string | null) => updatePrefs({ microphone: id });
  const testing = () => status().monitoring;
  const recording = () => status().phase === "recording";
  const live = () => testing() || recording();
  return (
    <Card title="Microphone">
      <View class="gap-1">
        <MicRow name="System default" checked={selected() === null} onPress={() => choose(null)} />
        {microphones().map((mic) => (
          <MicRow
            name={mic.isDefault ? `${mic.name} (default)` : mic.name}
            checked={selected() === mic.id}
            onPress={() => choose(mic.id)}
          />
        ))}
      </View>
      <View class="flex-row items-center gap-3">
        <Meter percent={live() ? meterPercent(status().level) : 0} tone={status().peakDbfs > -1 ? "red" : "violet"} />
        <Text class="w-16 text-right text-xs text-zinc-500 dark:text-zinc-400">
          {live() ? decibels(status().rmsDbfs) : "off"}
        </Text>
      </View>
      <View class="flex-row gap-2">
        <Btn
          label={testing() ? "Stop test" : "Test microphone"}
          disabled={recording()}
          onPress={() => GemVoice.setMonitor(!testing())}
        />
        <Btn label="Refresh" tone="quiet" onPress={() => microphones.refetch()} />
      </View>
      {status().device ? (
        <Text class="text-xs text-zinc-500 dark:text-zinc-400">Using {status().device}</Text>
      ) : null}
    </Card>
  );
}

function MicRow(props: { name: string; checked: boolean; onPress: () => void }) {
  return (
    <View
      class="flex-row items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-zinc-100 dark:hover:bg-zinc-700"
      onPress={props.onPress}
      role="radio"
      accessibilityLabel={props.name}
    >
      <View
        class={
          props.checked
            ? "h-3.5 w-3.5 rounded-full border-4 border-violet-600"
            : "h-3.5 w-3.5 rounded-full border border-zinc-400"
        }
      />
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">{props.name}</Text>
    </View>
  );
}

/** The dictation shortcut, how it behaves and how to change it. */
export function HotkeyCard() {
  const capturing = () => status().capturingHotkey;
  return (
    <Card title="Dictation hotkey">
      <View class="flex-row items-center gap-3">
        <View class="rounded-lg border border-zinc-300 bg-zinc-50 px-3 py-1.5 dark:border-zinc-600 dark:bg-zinc-900">
          <Text class="font-mono text-base text-zinc-900 dark:text-zinc-100">
            {capturing() ? "Press keys..." : status().hotkeyLabel}
          </Text>
        </View>
        <Segmented
          options={[
            { value: "hold", label: "Hold to talk" },
            { value: "toggle", label: "Press to toggle" },
          ]}
          value={prefs()?.hotkeyMode}
          onChange={(mode) => updatePrefs({ hotkeyMode: mode })}
        />
      </View>
      <Text class="text-xs text-zinc-500 dark:text-zinc-400">
        {capturing()
          ? "Press the new shortcut. Escape cancels."
          : prefs()?.hotkeyMode === "toggle"
            ? "Press once to start recording and again to transcribe and paste."
            : "Hold to record; release to transcribe and paste."}
      </Text>
      <View class="flex-row gap-2">
        <Btn
          label={capturing() ? "Cancel" : "Change shortcut"}
          onPress={() => GemVoice.captureHotkey(!capturing())}
        />
        <Btn label="Use F18" tone="quiet" onPress={() => attempt(() => GemVoice.resetHotkey())} />
      </View>
      {status().keyTapActive ? null : (
        <Text class="text-xs text-amber-700 dark:text-amber-300">
          The hotkey listener is off. Allow Input Monitoring and Accessibility, then reopen GemVoice.
        </Text>
      )}
    </Card>
  );
}

const PANES = [
  { key: "microphone", title: "Microphone", why: "Records your voice." },
  { key: "accessibility", title: "Accessibility", why: "Pastes into the focused app." },
  { key: "input_monitoring", title: "Input Monitoring", why: "Hears the global hotkey." },
] as const;

/** The macOS privacy permissions GemVoice needs, each with a link to its settings pane. */
export function PermissionsCard() {
  const perms = resource(() => GemVoice.permissions());
  const state = (key: (typeof PANES)[number]["key"]) => {
    const p = perms();
    if (!p) return "not_determined";
    return key === "microphone" ? p.microphone : key === "accessibility" ? p.accessibility : p.inputMonitoring;
  };
  return (
    <Card title="Permissions">
      {PANES.map((pane) => (
        <View class="flex-row items-center gap-3">
          <View class="flex-1 gap-0.5">
            <Text class="text-sm text-zinc-900 dark:text-zinc-100">{pane.title}</Text>
            <Text class="text-xs text-zinc-500 dark:text-zinc-400">{pane.why}</Text>
          </View>
          <Badge label={accessLabel(state(pane.key))} tone={state(pane.key) === "granted" ? "green" : "amber"} />
          <Btn
            label="Open Settings"
            tone="quiet"
            onPress={() => GemVoice.openPermission(pane.key).catch(fail)}
          />
        </View>
      ))}
      <View class="flex-row">
        <Btn label="Check again" tone="quiet" onPress={() => perms.refetch()} />
      </View>
    </Card>
  );
}
