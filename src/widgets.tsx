// Cards used on more than one page: microphone, hotkey and permissions.

import { resource, Text, View } from "nsh";
import { GemVoice, type Mic, type Perms } from "gemvoice-native";
import { accessLabel, decibels, meterPercent } from "./format";
import { attempt, fail, prefs, status, updatePrefs } from "./state";
import { DEFAULT_HOTKEY, IS_WINDOWS, RIGHT_OPTION, WINDOWS_PRESETS } from "./platformText";
import { Badge, Btn, Card, Keycap, Meter, Segmented } from "./ui";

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
      {microphones().length === 0 ? (
        <Text class="text-xs leading-normal text-amber-ink">
          No microphone found. Connect one, then press Refresh.
        </Text>
      ) : null}
      <View class="flex-row items-center gap-3">
        <Meter percent={live() ? meterPercent(status().level) : 0} tone={status().peakDbfs > -1 ? "rec" : "gem"} />
        <Text class="w-16 text-right text-xs text-ink-3">{live() ? decibels(status().rmsDbfs) : "off"}</Text>
      </View>
      <View class="flex-row gap-2.5">
        <Btn
          label={testing() ? "Stop test" : "Test microphone"}
          disabled={recording()}
          onPress={() => GemVoice.setMonitor(!testing())}
        />
        <Btn label="Refresh" tone="quiet" onPress={() => microphones.refetch()} />
      </View>
      {status().device ? <Text class="text-xs text-ink-3">Using {status().device}</Text> : null}
    </Card>
  );
}

function MicRow(props: { name: string; checked: boolean; onPress: () => void }) {
  return (
    <View
      class={`min-h-11 flex-row items-center gap-3 rounded-[10px] px-3 hover:bg-chip/60 ${props.checked ? "bg-chip" : ""}`}
      onPress={props.onPress}
      role="radio"
      accessibilityLabel={props.name}
    >
      <View
        class={
          props.checked
            ? "h-[18px] w-[18px] items-center justify-center rounded-full border-2 border-gem"
            : "h-[18px] w-[18px] rounded-full border-2 border-edge"
        }
      >
        {props.checked ? <View class="h-2 w-2 rounded-full bg-gem" /> : null}
      </View>
      <Text class={`flex-1 text-sm ${props.checked ? "font-medium text-ink" : "text-ink-soft"}`}>{props.name}</Text>
    </View>
  );
}

/** The dictation shortcut, how it behaves and how to change it. */
export function HotkeyCard() {
  const capturing = () => status().capturingHotkey;
  return (
    <Card title="Dictation hotkey">
      <View class="flex-row flex-wrap items-center gap-3.5">
        <Keycap label={capturing() ? "Press keys..." : status().hotkeyLabel} />
        <Segmented
          options={[
            { value: "hold", label: "Hold to talk" },
            { value: "toggle", label: "Press to toggle" },
          ]}
          value={prefs()?.hotkeyMode}
          onChange={(mode) => updatePrefs({ hotkeyMode: mode })}
        />
      </View>
      <Text class="text-xs leading-normal text-ink-3">
        {capturing()
          ? "Press the new shortcut. Escape cancels."
          : prefs()?.hotkeyMode === "toggle"
            ? `Press once to start recording and again to transcribe and ${IS_WINDOWS ? "type" : "paste"}.`
            : `Hold to record; release to transcribe and ${IS_WINDOWS ? "type" : "paste"}.`}
      </Text>
      <View class="flex-row flex-wrap gap-2.5">
        <Btn label={capturing() ? "Cancel" : "Change shortcut"} onPress={() => GemVoice.captureHotkey(!capturing())} />
        {IS_WINDOWS ? (
          <>
            <Btn label={`Use ${DEFAULT_HOTKEY}`} tone="quiet" onPress={() => attempt(() => GemVoice.resetHotkey())} />
            {WINDOWS_PRESETS.map((preset) => (
              <Btn label={preset.label} tone="quiet" onPress={() => attempt(() => GemVoice.setHotkeyPreset(preset.id))} />
            ))}
          </>
        ) : (
          <View class="flex-row shrink-0 gap-2.5">
            <Btn
              label={`Use ${DEFAULT_HOTKEY}`}
              tone={status().hotkeyLabel === DEFAULT_HOTKEY ? "plain" : "quiet"}
              onPress={() => attempt(() => GemVoice.resetHotkey())}
            />
            <Btn
              label={`Use ${RIGHT_OPTION.label}`}
              tone={status().hotkeyLabel === RIGHT_OPTION.label ? "plain" : "quiet"}
              onPress={() => attempt(() => GemVoice.setHotkeyPreset(RIGHT_OPTION.id))}
            />
          </View>
        )}
      </View>
      {status().keyTapActive ? null : (
        <Text class="text-xs leading-normal text-amber-ink">
          {IS_WINDOWS
            ? "The hotkey listener is off. Quit GemVoice from the tray and open it again."
            : "The hotkey listener is off. Allow Input Monitoring and Accessibility, then reopen GemVoice."}
        </Text>
      )}
    </Card>
  );
}

const ALL_PANES = [
  { key: "microphone", title: "Microphone", why: "Records your voice." },
  { key: "accessibility", title: "Accessibility", why: "Pastes into the focused app." },
  { key: "input_monitoring", title: "Input Monitoring", why: "Hears the global hotkey." },
] as const;

type Pane = (typeof ALL_PANES)[number]["key"];

/** Windows asks only for the microphone: its hotkey hook and typing need no grant. */
const PANES = IS_WINDOWS ? ALL_PANES.filter((pane) => pane.key === "microphone") : ALL_PANES;

function access(perms: Perms | undefined, key: Pane): string {
  if (!perms) return "not_determined";
  return key === "microphone" ? perms.microphone : key === "accessibility" ? perms.accessibility : perms.inputMonitoring;
}

/** Whether any permission GemVoice needs is not granted yet (unknown counts as granted). */
export function permissionsMissing(perms: Perms | undefined): boolean {
  return perms !== undefined && PANES.some((pane) => access(perms, pane.key) !== "granted");
}

/** Where Windows keeps the microphone switches that block GemVoice. */
export const MIC_OFF_WINDOWS =
  'Microphone access is off in Windows Settings > Privacy & security > Microphone. Turn on "Microphone access" and "Let desktop apps access your microphone", then press Check again.';

/** The privacy permissions GemVoice needs, each with a link to its settings page. */
export function PermissionsCard(props: { perms: Perms | undefined; onRefresh: () => void }) {
  return (
    <Card title="Permissions" aside={<Btn label="Check again" tone="quiet" onPress={props.onRefresh} />}>
      {PANES.map((pane) => (
        <View class="min-h-12 flex-row items-center gap-3 border-t border-line pt-2">
          <View class="flex-1 gap-0.5">
            <Text class="text-sm font-medium text-ink">{pane.title}</Text>
            <Text class="text-xs text-ink-3">{pane.why}</Text>
          </View>
          <Badge
            label={accessLabel(access(props.perms, pane.key))}
            tone={access(props.perms, pane.key) === "granted" ? "teal" : "amber"}
          />
          <Btn label="Open Settings" tone="quiet" onPress={() => GemVoice.openPermission(pane.key).catch(fail)} />
        </View>
      ))}
      {IS_WINDOWS && access(props.perms, "microphone") === "denied" ? (
        <Text class="text-xs leading-normal text-amber-ink">{MIC_OFF_WINDOWS}</Text>
      ) : null}
    </Card>
  );
}
