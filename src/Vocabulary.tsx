// Vocabulary: the custom terms sent to gemini-transcribe-1, with Hex import.

import { computed, Scroll, signal, Text, View } from "nsh";
import { GemVoice, type Term } from "gemvoice-native";
import { attempt, fail, inform, status, version } from "./state";
import { Badge, Btn, Card, Field, Heading, Toggle } from "./ui";

export function Vocabulary() {
  const query = signal("");
  const draft = signal("");
  const importing = signal(false);
  const limit = GemVoice.vocabularyLimit();
  const terms = computed<Term[]>(() => {
    version();
    return attempt(() => GemVoice.vocabulary(query())) ?? [];
  });
  const add = () => {
    const text = draft().trim();
    if (!text) return;
    if (attempt(() => GemVoice.addTerm(text)) !== undefined) draft.set("");
  };
  const importHex = () => {
    importing.set(true);
    GemVoice.importHex()
      .then((report) => {
        const extra = [
          report.duplicates ? `${report.duplicates} already here` : "",
          report.invalid ? `${report.invalid} skipped` : "",
          report.overLimit ? `${report.overLimit} over the limit` : "",
        ].filter(Boolean);
        inform(`Imported ${report.added} terms from Hex${extra.length ? ` (${extra.join(", ")})` : ""}`);
      })
      .catch(fail)
      .finally(() => importing.set(false));
  };
  return (
    <View class="flex-1 p-6 gap-4">
      <Heading
        title="Vocabulary"
        subtitle="Names, jargon and spellings that dictation should get right. Used in Vocabulary mode only."
      />
      <View class="flex-row items-center gap-3">
        <Text testID="vocab-count" class="text-sm font-medium text-zinc-900 dark:text-zinc-100">
          {`${status().vocabularyTotal}/${limit}`}
        </Text>
        <Text class="text-sm text-zinc-500 dark:text-zinc-400">{`${status().vocabularyActive} on`}</Text>
        <View class="flex-1" />
        <Btn
          label={importing() ? "Importing..." : "Import from Hex"}
          disabled={importing()}
          onPress={importHex}
        />
      </View>
      <View class="flex-row items-center gap-2">
        <Field testID="vocab-new" value={draft()} placeholder="Add a term, like Kubernetes" onChange={draft.set} onSubmit={add} />
        <Btn label="Add" tone="primary" disabled={draft().trim().length === 0} onPress={add} />
      </View>
      <Field testID="vocab-search" value={query()} placeholder="Search terms" onChange={query.set} />
      <Scroll class="flex-1" contentClass="gap-2 pb-6">
        {terms().length === 0 ? (
          <Text class="text-sm text-zinc-500 dark:text-zinc-400">
            {query() ? "No term matches the search." : "No terms yet. Add one or import them from Hex."}
          </Text>
        ) : null}
        <Each of={terms()} key={(term) => term.id}>
          {(term) => <TermRow term={term()} />}
        </Each>
      </Scroll>
    </View>
  );
}

function TermRow(props: { term: Term }) {
  const editing = signal(false);
  const text = signal(props.term.term);
  const save = () => {
    if (attempt(() => GemVoice.renameTerm(props.term.id, text().trim())) !== undefined || text() === props.term.term) {
      editing.set(false);
    }
  };
  return (
    <Card class="py-2">
      <View class="flex-row items-center gap-3">
        {editing() ? (
          <>
            <Field value={text()} onChange={text.set} onSubmit={save} />
            <Btn label="Save" tone="primary" onPress={save} />
            <Btn label="Cancel" tone="quiet" onPress={() => editing.set(false)} />
          </>
        ) : (
          <>
            <View class="flex-1">
              <Toggle
                label={props.term.term}
                checked={props.term.enabled}
                onChange={(on) => attempt(() => GemVoice.setTermEnabled(props.term.id, on))}
              />
            </View>
            {props.term.source === "hex" ? <Badge label="Hex" tone="violet" /> : null}
            <Btn
              label="Edit"
              tone="quiet"
              onPress={() => {
                text.set(props.term.term);
                editing.set(true);
              }}
            />
            <Btn label="Remove" tone="quiet" onPress={() => attempt(() => GemVoice.removeTerm(props.term.id))} />
          </>
        )}
      </View>
    </Card>
  );
}
