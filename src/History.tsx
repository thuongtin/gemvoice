// History: every transcript kept, searchable, with copy, paste-last and delete.

import { computed, Scroll, signal, Text, View } from "nsh";
import { GemVoice, type Entry } from "gemvoice-native";
import { ago, duration, usd } from "./format";
import { attempt, inform, status, version } from "./state";
import { Badge, Btn, Card, Field, Heading } from "./ui";

export function History() {
  const query = signal("");
  const confirming = signal(false);
  const entries = computed<Entry[]>(() => {
    version();
    return attempt(() => GemVoice.history(query())) ?? [];
  });
  return (
    <View class="flex-1 p-6 gap-4">
      <Heading
        title="History"
        subtitle={`${status().historyCount} transcripts, ${usd(status().totalCostUsd)} in total.`}
      />
      <View class="flex-row items-center gap-2">
        <Field testID="history-search" value={query()} placeholder="Search transcripts" onChange={query.set} />
        <Btn label="Paste last" onPress={() => attempt(() => GemVoice.pasteLast())} />
        {confirming() ? (
          <>
            <Btn
              label="Delete all"
              tone="danger"
              onPress={() => {
                GemVoice.clearHistory();
                confirming.set(false);
                inform("History cleared");
              }}
            />
            <Btn label="Keep" tone="quiet" onPress={() => confirming.set(false)} />
          </>
        ) : (
          <Btn
            label="Clear all"
            tone="quiet"
            disabled={status().historyCount === 0}
            onPress={() => confirming.set(true)}
          />
        )}
      </View>
      <Scroll class="flex-1" contentClass="gap-3 pb-6">
        {entries().length === 0 ? (
          <Text class="text-sm text-zinc-500 dark:text-zinc-400">
            {query() ? "No transcript matches the search." : "Your transcripts will show up here."}
          </Text>
        ) : null}
        <Each of={entries()} key={(entry) => entry.id}>
          {(entry) => <EntryRow entry={entry()} />}
        </Each>
      </Scroll>
    </View>
  );
}

function EntryRow(props: { entry: Entry }) {
  return (
    <Card>
      <View class="flex-row flex-wrap items-center gap-2">
        <Badge label={props.entry.kind === "file" ? "File" : "Dictation"} tone="violet" />
        <Badge label={props.entry.mode === "diarization" ? "Speakers" : "Vocabulary"} />
        {props.entry.languageCode ? <Badge label={props.entry.languageCode} /> : null}
        {props.entry.truncated ? <Badge label="Truncated" tone="red" /> : null}
        <Text class="text-xs text-zinc-500 dark:text-zinc-400">{ago(props.entry.timestampMs, Date.now())}</Text>
        <Text class="text-xs text-zinc-500 dark:text-zinc-400">{duration(props.entry.durationMs)}</Text>
        <Text class="text-xs text-zinc-500 dark:text-zinc-400">{usd(props.entry.costUsd)}</Text>
        {props.entry.sourceName ? (
          <Text class="text-xs text-zinc-500 dark:text-zinc-400">{props.entry.sourceName}</Text>
        ) : null}
      </View>
      <Text class="select-text text-sm text-zinc-900 dark:text-zinc-100">
        {props.entry.transcript}
      </Text>
      <View class="flex-row gap-2">
        <Btn
          label="Copy"
          tone="quiet"
          onPress={() => {
            if (GemVoice.copy(props.entry.transcript)) inform("Copied");
          }}
        />
        <Btn
          label="Delete"
          tone="quiet"
          onPress={() => attempt(() => GemVoice.deleteEntry(props.entry.id))}
        />
      </View>
    </Card>
  );
}
