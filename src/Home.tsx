// Home: dictation status and controls, microphone, hotkey, permissions and the latest transcript.

import { Scroll, Text, View } from "nsh";
import { GemVoice } from "gemvoice-native";
import { clock, duration, usd } from "./format";
import { attempt, isBusy, phaseTitle, status } from "./state";
import { Badge, Btn, Card, Heading, Pair } from "./ui";
import { HotkeyCard, MicrophoneCard, PermissionsCard } from "./widgets";

export function Home() {
  const phase = () => status().phase;
  return (
    <Scroll class="flex-1" contentClass="p-6 gap-4">
      <Heading title="Home" subtitle={`Hold ${status().hotkeyLabel} anywhere to dictate.`} />
      <Card title="Dictation">
        <View class="flex-row items-center gap-3">
          <View
            class={
              phase() === "recording"
                ? "h-3 w-3 rounded-full bg-red-500 animate-pulse"
                : phase() === "error"
                  ? "h-3 w-3 rounded-full bg-amber-500"
                  : isBusy(phase())
                    ? "h-3 w-3 rounded-full bg-violet-500 animate-pulse"
                    : "h-3 w-3 rounded-full bg-emerald-500"
            }
          />
          <Text class="text-lg font-medium text-zinc-900 dark:text-zinc-100">{phaseTitle(phase())}</Text>
          {phase() === "recording" ? (
            <Text class="font-mono text-sm text-zinc-500 dark:text-zinc-400">{clock(status().elapsedMs)}</Text>
          ) : null}
          <View class="flex-1" />
          <Btn
            testID="dictate"
            tone="primary"
            label={phase() === "recording" ? "Stop and transcribe" : "Start dictation"}
            disabled={phase() === "transcribing" || phase() === "pasting"}
            onPress={() => GemVoice.toggleDictation()}
          />
          {isBusy(phase()) ? <Btn label="Cancel" onPress={() => GemVoice.cancelDictation()} /> : null}
        </View>
        {status().error ? (
          <View class="flex-row items-center gap-2 rounded-lg bg-red-50 p-2 dark:bg-red-950">
            <Text class="flex-1 text-sm text-red-700 dark:text-red-300">{status().error ?? ""}</Text>
            <Btn label="Dismiss" tone="quiet" onPress={() => GemVoice.cancelDictation()} />
          </View>
        ) : null}
        {status().message ? (
          <View class="flex-row items-center gap-2 rounded-lg bg-violet-50 p-2 dark:bg-violet-950">
            <Text class="flex-1 text-sm text-violet-800 dark:text-violet-200">{status().message ?? ""}</Text>
            <Btn label="OK" tone="quiet" onPress={() => GemVoice.dismissMessage()} />
          </View>
        ) : null}
      </Card>
      <LatestCard />
      <View class="flex-row gap-4">
        <View class="flex-1 gap-4">
          <MicrophoneCard />
        </View>
        <View class="flex-1 gap-4">
          <HotkeyCard />
          <PermissionsCard />
        </View>
      </View>
    </Scroll>
  );
}

function LatestCard() {
  return (
    <Card title="Latest transcript">
      {status().latest ? (
        <View class="gap-3">
          <Text class="select-text text-base text-zinc-900 dark:text-zinc-100">
            {status().latest?.transcript ?? ""}
          </Text>
          <View class="flex-row flex-wrap gap-2">
            <Badge label={status().latest?.kind === "file" ? "File" : "Dictation"} tone="violet" />
            <Badge label={duration(status().latest?.durationMs ?? 0)} />
            <Badge label={`${duration(status().latest?.latencyMs ?? 0)} to text`} />
            <Badge label={usd(status().latest?.costUsd ?? 0)} tone="green" />
            {status().latest?.truncated ? <Badge label="Truncated" tone="red" /> : null}
          </View>
          <View class="flex-row gap-2">
            <Btn label="Copy" onPress={() => GemVoice.copy(status().latest?.transcript ?? "")} />
            <Btn label="Paste last" onPress={() => attempt(() => GemVoice.pasteLast())} />
          </View>
        </View>
      ) : (
        <Text class="text-sm text-zinc-500 dark:text-zinc-400">
          Nothing yet. Hold the hotkey, speak, and release: the text lands where your cursor is.
        </Text>
      )}
      <View class="gap-1 border-t border-zinc-100 pt-2 dark:border-zinc-700">
        <Pair label="Transcripts kept" value={`${status().historyCount}`} />
        <Pair label="Spent so far" value={usd(status().totalCostUsd)} />
        <Pair label="Vocabulary in use" value={`${status().vocabularyActive} terms`} />
      </View>
    </Card>
  );
}
