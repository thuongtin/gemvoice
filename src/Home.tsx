// Home: the dictation hero with the live microphone, the latest transcript, totals, recent
// transcripts and, while one is missing, the macOS permissions.

import { computed, resource, Scroll, Text, View } from "nsh";
import { GemVoice, type Entry } from "gemvoice-native";
import { ago, clock, decibels, duration, timeOfDay, usd } from "./format";
import { wave } from "./Hud";
import { barOpacity, PANEL_BARS, panelBarHeight } from "./hudLayout";
import { ICONS } from "./icons";
import { IS_WINDOWS } from "./platformText";
import { attempt, canCancel, copyText, isBusy, page, phaseTitle, prefs, status, version } from "./state";
import { Badge, Btn, Card, Dot, Eyebrow, Heading, Icon, Keycap, Stat } from "./ui";
import { PermissionsCard, permissionsMissing } from "./widgets";

export function Home() {
  const perms = resource(() => GemVoice.permissions());
  return (
    <Scroll class="flex-1" contentClass="px-10 pt-2 pb-10 gap-6">
      <Heading title="Home" subtitle="Your voice, typed into any app.">
        <PhasePill />
      </Heading>
      <Banners />
      <Hero />
      <View class="flex-row flex-wrap gap-5">
        <LatestCard />
        <View class="gap-3" style={{ flexGrow: 1, flexShrink: 1, flexBasis: 240 }}>
          <Stat label="Transcripts kept" value={`${status().historyCount}`} icon={ICONS.statTranscripts} />
          <Stat label="Spent so far" value={usd(status().totalCostUsd)} icon={ICONS.statCost} />
          <Stat label="Vocabulary in use" value={`${status().vocabularyActive} terms`} icon={ICONS.statVocabulary} />
        </View>
      </View>
      <RecentCard />
      {permissionsMissing(perms()) ? <PermissionsCard perms={perms()} onRefresh={() => perms.refetch()} /> : null}
    </Scroll>
  );
}

/** The engine's phase as a colored pill. */
function PhasePill() {
  const phase = () => status().phase;
  const box = () =>
    phase() === "recording"
      ? "bg-danger-bg"
      : phase() === "error"
        ? "bg-amber-bg"
        : isBusy(phase())
          ? "bg-violet-bg"
          : "bg-teal-bg";
  const text = () =>
    phase() === "recording"
      ? "text-danger"
      : phase() === "error"
        ? "text-amber-ink"
        : isBusy(phase())
          ? "text-violet-ink"
          : "text-teal-ink";
  return (
    <View class={`h-8 flex-row items-center gap-2 rounded-full px-3.5 ${box()}`}>
      <Dot tone={phase() === "recording" ? "rec" : phase() === "error" ? "amber" : "gem"} />
      <Text class={`text-[13px] font-medium ${text()}`}>
        {phase() === "recording" ? `Recording ${clock(status().elapsedMs)}` : phaseTitle(phase())}
      </Text>
    </View>
  );
}

/** The engine's error and message lines. */
function Banners() {
  return (
    <>
      {status().error ? (
        <View class="flex-row items-center gap-3 rounded-xl border border-amber-line bg-amber-bg px-4 py-2">
          <Icon src={ICONS.warn} />
          <Text class="flex-1 text-sm text-amber-ink">{status().error ?? ""}</Text>
          <Btn label="Dismiss" tone="quiet" onPress={() => GemVoice.cancelDictation()} />
        </View>
      ) : null}
      {status().message ? (
        <View class="flex-row items-center gap-3 rounded-xl border border-line bg-teal-bg px-4 py-2">
          <Text class="flex-1 text-sm text-teal-ink">{status().message ?? ""}</Text>
          <Btn label="OK" tone="quiet" onPress={() => GemVoice.dismissMessage()} />
        </View>
      ) : null}
    </>
  );
}

/** How to dictate, the dictation buttons and the live microphone. */
function Hero() {
  const phase = () => status().phase;
  const engine = () => prefs()?.tinyAsr ? "TinyASR on this device" : "Gemini";
  const toggle = () => prefs()?.hotkeyMode === "toggle";
  return (
    <View class="flex-row flex-wrap gap-7 rounded-xl border border-panel-line bg-panel p-7">
      <View class="gap-3.5" style={{ flexGrow: 3, flexShrink: 1, flexBasis: 340 }}>
        <Eyebrow label="Dictation" />
        <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1">
          <Text class="text-[30px] font-semibold tracking-tight text-ink">
            {toggle() ? "Press" : "Hold"}
          </Text>
          <Keycap label={status().capturingHotkey ? "..." : status().hotkeyLabel} large />
          <Text class="text-[30px] font-semibold tracking-tight text-ink">
            {toggle() ? "to start dictating" : "anywhere to dictate"}
          </Text>
        </View>
        <Text class="max-w-[460px] text-sm leading-relaxed text-ink-2">
          {toggle()
            ? `Press it again to transcribe with ${engine()} and ${OUTPUT_VERB}. Press Escape to cancel.`
            : `Release to transcribe with ${engine()} and ${OUTPUT_VERB}. Press Escape to cancel.`}
        </Text>
        <View class="mt-1.5 flex-row flex-wrap gap-2.5">
          <Btn
            testID="dictate"
            tone="primary"
            large
            icon={ICONS.micOnGem}
            label={phase() === "recording" ? "Stop and transcribe" : "Start dictation"}
            disabled={phase() === "transcribing" || phase() === "pasting"}
            onPress={() => GemVoice.toggleDictation()}
          />
          {canCancel() ? (
            <Btn label="Cancel" tone="outline" large onPress={() => GemVoice.cancelDictation()} />
          ) : (
            <Btn label="Transcribe a file" tone="outline" large onPress={() => page.set("file")} />
          )}
        </View>
      </View>
      <MicPanel />
    </View>
  );
}

/** The input device, its level and a waveform that moves while recording or testing. */
function MicPanel() {
  const live = () => status().phase === "recording" || status().monitoring;
  const languages = () => prefs()?.tinyAsr ? [prefs()?.tinyLanguage || "Auto-detect"] : prefs()?.languageCodes ?? [];
  return (
    <View
      class="gap-3.5 rounded-[10px] border border-line bg-well p-[18px]"
      style={{ flexGrow: 2, flexShrink: 1, flexBasis: 280 }}
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-1 flex-row items-center gap-2">
          <Icon src={ICONS.mic} />
          <Text class="flex-1 line-clamp-1 text-sm font-medium text-ink">{status().device ?? (status().phase === "recording" ? "Starting microphone..." : "System default microphone")}</Text>
        </View>
        <Text class="text-xs text-ink-3">{live() ? decibels(status().rmsDbfs) : "idle"}</Text>
      </View>
      <View class="h-16 flex-row items-center">
        {wave().map((level, index) => (
          <View class="flex-1 items-center">
            <View
              class="w-[3px] rounded-full bg-gem"
              style={{
                height: panelBarHeight(level),
                opacity: live() ? barOpacity(index, PANEL_BARS) : 0.3,
              }}
            />
          </View>
        ))}
      </View>
      <View class="flex-row flex-wrap gap-1.5">
        <Badge label={prefs()?.hotkeyMode === "toggle" ? "Press to toggle" : "Hold to talk"} />
        <Badge label={outputLabel(prefs()?.pasteMethod)} />
        <Badge label={languages().length > 0 ? languages().join(", ") : "Any language"} />
      </View>
    </View>
  );
}

/** What happens to a transcript, as Home says it. */
const OUTPUT_VERB = IS_WINDOWS ? "insert it into the field you started in" : "paste into the focused app";

/** The output badge: Windows inserts and never pastes. */
function outputLabel(method: string | undefined): string {
  if (method === "copy_only") return IS_WINDOWS ? "History only" : "Copy only";
  return IS_WINDOWS ? "Insert into app" : "Paste into app";
}

/** The newest transcript with its numbers and the copy and paste buttons (Windows: copy only, since a
 * paste from here would go into GemVoice itself). */
function LatestCard() {
  const latest = () => status().latest ?? null;
  return (
    <View
      class="gap-4 rounded-xl border border-panel-line bg-panel p-6"
      style={{ flexGrow: 2, flexShrink: 1, flexBasis: 420 }}
    >
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-[17px] font-semibold text-ink">
          Latest transcript
        </Text>
        {latest() ? <Text class="text-xs text-ink-3">{ago(latest()?.timestampMs ?? 0, Date.now())}</Text> : null}
      </View>
      {latest() ? (
        <>
          <Text class="select-text text-[17px] leading-relaxed text-ink">{latest()?.transcript ?? ""}</Text>
          <View class="flex-row flex-wrap gap-1.5">
            {latest()?.kind === "file" ? <Badge label="File" tone="violet" /> : <Badge label="Dictation" tone="teal" />}
            <Badge label={duration(latest()?.durationMs ?? 0)} />
            <Badge label={`${duration(latest()?.latencyMs ?? 0)} to text`} />
            <Badge label={usd(latest()?.costUsd ?? 0)} />
            {latest()?.truncated ? <Badge label="Truncated" tone="amber" /> : null}
          </View>
          <View class="flex-1" />
          <View class="flex-row gap-2.5">
            <Btn label="Copy" icon={ICONS.copy} onPress={() => copyText(latest()?.transcript ?? "")} />
            {IS_WINDOWS ? null : (
              <Btn label="Paste last" icon={ICONS.paste} onPress={() => attempt(() => GemVoice.pasteLast())} />
            )}
          </View>
        </>
      ) : (
        <Text class="text-sm leading-relaxed text-ink-2">
          Nothing yet. Hold the hotkey, speak, and release: the text lands where your cursor is.
        </Text>
      )}
    </View>
  );
}

/** A few transcripts before the latest one, with a link to History. */
function RecentCard() {
  const recent = computed<Entry[]>(() => {
    version();
    return attempt(() => GemVoice.earlierEntries()) ?? [];
  });
  return (
    <>
      {recent().length === 0 ? null : (
        <Card
          title="Earlier"
          aside={<Btn label="Open history" tone="quiet" onPress={() => page.set("history")} />}
        >
          <View>
            {recent().map((entry) => (
              <View class="min-h-12 flex-row items-center gap-4 border-t border-line">
                <Text class="w-12 text-xs text-ink-3">{timeOfDay(entry.timestampMs)}</Text>
                <Text class="flex-1 line-clamp-1 text-sm text-ink-soft">{entry.transcript}</Text>
                <Badge label={entry.kind === "file" ? "File" : "Dictation"} />
              </View>
            ))}
          </View>
        </Card>
      )}
    </>
  );
}
