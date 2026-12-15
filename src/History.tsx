// History: every transcript kept, searchable and filtered by kind, grouped by day, with copy,
// paste-last and delete.

import { computed, Scroll, signal, Text, View } from "nsh";
import { GemVoice, type Entry } from "gemvoice-native";
import { dayKey, dayLabel, duration, groupBy, timeOfDay, usd } from "./format";
import { ICONS } from "./icons";
import { IS_WINDOWS } from "./platformText";
import { attempt, copyText, fail, historyHealth, inform, status } from "./state";
import { Badge, Btn, Field, Heading, IconBtn, Segmented } from "./ui";

const PAGE_SIZE = 50;

type Kind = "all" | "dictation" | "file";

type Deletion = { ticket: string; kind: "entry" | "all"; saving: boolean };
// Keep the accepted ticket when the user leaves and returns to History.
const deletion = signal<Deletion | null>(null);

async function saveDeletion(edit: Deletion) {
  deletion.set({ ...edit, saving: true });
  try {
    await GemVoice.commitHistoryRevision(edit.ticket);
    deletion.set(null);
    inform(edit.kind === "all" ? "History cleared" : "Transcript deleted");
  } catch {
    deletion.set({ ...edit, saving: false });
  }
}

function retryDeletion() {
  const edit = deletion();
  if (edit && !edit.saving) void saveDeletion(edit);
}

export function History() {
  const query = signal("");
  const kind = signal<Kind>("all");
  const confirming = signal(false);
  const limit = signal(PAGE_SIZE);
  const revision = computed(() => historyHealth().acceptedRevision);
  const deleteHistory = (id?: string) => {
    if (deletion()) return;
    try {
      const ticket = id === undefined ? GemVoice.clearHistory() : GemVoice.deleteEntry(id);
      confirming.set(false);
      void saveDeletion({ ticket, kind: id === undefined ? "all" : "entry", saving: true });
    } catch (error) {
      // Acceptance failed: the user can still keep the entries.
      fail(error);
    }
  };
  const found = computed(() => {
    revision();
    return attempt(() => GemVoice.historyPage(query(), kind(), limit() + 1)) ?? [];
  });
  const entries = computed<Entry[]>(() => found().slice(0, limit()));
  const days = computed(() => groupBy(entries(), (entry) => dayKey(entry.timestampMs)));
  return (
    <View class="flex-1 gap-5 px-10 pt-2">
      <Heading
        title="History"
        subtitle={`${status().historyCount} transcripts, ${usd(status().totalCostUsd)} in total.`}
      >
        <View class="flex-row gap-2.5">
          {IS_WINDOWS ? null : (
            <Btn label="Paste last" icon={ICONS.paste} onPress={() => attempt(() => GemVoice.pasteLast())} />
          )}
          {confirming() ? (
            <>
              <Btn
                label="Delete all"
                tone="danger"
                onPress={() => deleteHistory()}
              />
              <Btn label="Keep" tone="quiet" onPress={() => confirming.set(false)} />
            </>
          ) : (
            <Btn
              label="Clear all"
              tone="danger"
              disabled={deletion() !== null || status().historyCount === 0}
              onPress={() => confirming.set(true)}
            />
          )}
        </View>
      </Heading>
      {deletion() ? (
        <View class="flex-row items-center gap-3 rounded-lg border border-panel-line bg-panel px-4 py-3">
          <Text class="flex-1 text-sm text-ink-2">
            {deletion()?.saving ? "Saving History deletion..." : "Could not confirm the deletion was saved to disk."}
          </Text>
          {deletion()?.saving ? null : <Btn label="Retry save" onPress={retryDeletion} />}
        </View>
      ) : null}
      <View class="flex-row items-center gap-3">
        <Field
          testID="history-search"
          icon={ICONS.search}
          value={query()}
          placeholder="Search transcripts"
          onChange={(value) => { limit.set(PAGE_SIZE); query.set(value); }}
        />
        <Segmented
          options={[
            { value: "all", label: "All" },
            { value: "dictation", label: "Dictation" },
            { value: "file", label: "File" },
          ]}
          value={kind()}
          onChange={(value) => { limit.set(PAGE_SIZE); kind.set(value); }}
        />
      </View>
      <Scroll class="flex-1" contentClass="gap-5 pb-10">
        {entries().length === 0 ? (
          <Text class="text-sm text-ink-2">
            {query() || kind() !== "all" ? "No transcript matches." : "Your transcripts will show up here."}
          </Text>
        ) : null}
        <Each of={days()} key={(day) => day.key}>
          {(day) => (
            <View class="gap-2.5">
              <Text class="text-xs font-semibold uppercase tracking-widest text-ink-3">
                {dayLabel(day().items[0]?.timestampMs ?? 0, Date.now())}
              </Text>
              <Each of={day().items} key={(entry) => entry.id}>
                {(entry) => <EntryRow entry={entry()} onDelete={deleteHistory} />}
              </Each>
            </View>
          )}
        </Each>
        {found().length > limit() ? (
          <Btn label="Load more" onPress={() => limit.set(limit() + PAGE_SIZE)} />
        ) : null}
      </Scroll>
    </View>
  );
}

function EntryRow(props: { entry: Entry; onDelete: (id: string) => void }) {
  const entry = () => props.entry;
  return (
    <View class="flex-row gap-[18px] rounded-xl border border-panel-line bg-panel px-5 py-[18px]">
      <View class="w-14 gap-1 pt-0.5">
        <Text class="text-[13px] font-medium text-ink-soft">{timeOfDay(entry().timestampMs)}</Text>
        <Text class="text-xs text-ink-3">{duration(entry().durationMs)}</Text>
      </View>
      <View class="flex-1 gap-2.5">
        <Text class="select-text text-[15px] leading-relaxed text-ink">{entry().transcript}</Text>
        <View class="flex-row flex-wrap items-center gap-1.5">
          {entry().kind === "file" ? <Badge label="File" tone="violet" /> : <Badge label="Dictation" tone="teal" />}
          {entry().sourceName ? <Badge label={entry().sourceName ?? ""} /> : null}
          {entry().languageCode ? <Badge label={entry().languageCode ?? ""} /> : null}
          <Badge label={entry().mode === "diarization" ? "Speakers" : "Vocabulary"} />
          {entry().kind === "file" ? null : <Badge label={entry().transport === "live" ? "Live" : "Batch"} />}
          {entry().truncated ? <Badge label="Truncated" tone="amber" /> : null}
          <Text class="ml-1 text-xs text-ink-3">{usd(entry().costUsd)}</Text>
        </View>
      </View>
      <View class="flex-row gap-2">
        <IconBtn
          label="Copy"
          icon={ICONS.copyChip}
          onPress={() => copyText(entry().transcript)}
        />
        <IconBtn
          label="Delete"
          tone="danger"
          icon={ICONS.trash}
          disabled={deletion() !== null}
          onPress={() => props.onDelete(entry().id)}
        />
      </View>
    </View>
  );
}
