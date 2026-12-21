// Vocabulary: the custom terms sent to gemini-transcribe-1, with Hex import.

import { computed, Scroll, signal, Text, View, type ViewRef } from "nsh";
import { GemVoice, type Term } from "gemvoice-native";
import { parseSpellings } from "./format";
import { attempt, fail, inform, status, succeeds, suggestions, version } from "./state";
import { ICONS } from "./icons";
import { Badge, Btn, Field, Heading, OnOff } from "./ui";

export function Vocabulary() {
  const query = signal("");
  const draft = signal("");
  const importing = signal(false);
  const limit = GemVoice.vocabularyLimit();
  const terms = computed<Term[]>(() => {
    version();
    return attempt(() => GemVoice.vocabulary(query())) ?? [];
  });
  let field: ViewRef | undefined;
  // The field keeps the focus through Return (an nsh input blurs on submit by default) and takes it
  // back after Add, so terms can be typed one after another.
  const add = () => {
    field?.focus();
    const text = draft().trim();
    if (!text) return;
    if (attempt(() => GemVoice.addTerm(text)) !== undefined) draft.set("");
  };
  const resolve = (to: string, accept: boolean) => {
    attempt(() => GemVoice.resolveSuggestion(to, accept));
    if (accept) field?.focus();
  };
  const importHex = () => {
    importing.set(true);
    GemVoice.importHex()
      .then((report) => {
        const extra = [
          report.duplicates ? `${report.duplicates} already here` : "",
          report.invalid ? `${report.invalid} skipped` : "",
          report.overLimit ? `${report.overLimit} over the limit` : "",
          report.spellingsAdded ? `${report.spellingsAdded} new sounds-like spellings` : "",
        ].filter(Boolean);
        inform(`Imported ${report.added} terms from Hex${extra.length ? ` (${extra.join(", ")})` : ""}`);
      })
      .catch(fail)
      .finally(() => importing.set(false));
  };
  return (
    <View class="flex-1 gap-5 px-10 pt-2">
      <Heading
        title="Vocabulary"
        subtitle="Names, jargon and spellings that dictation should get right. Terms guide Vocabulary mode; sounds-like spellings are replaced in every transcript."
      />
      <View class="flex-row items-center gap-3">
        <Text testID="vocab-count" class="text-[17px] font-semibold text-ink">
          {`${status().vocabularyTotal}/${limit}`}
        </Text>
        <Text class="text-sm text-ink-3">{`${status().vocabularyActive} on`}</Text>
        <View class="flex-1" />
        <Btn
          label={importing() ? "Importing..." : "Import from Hex"}
          tone="outline"
          disabled={importing()}
          onPress={importHex}
        />
      </View>
      <View class="flex-row items-center gap-2">
        <Field
          testID="vocab-new"
          ref={(node) => (field = node)}
          keepFocus
          value={draft()} placeholder="Add a term, like Kubernetes" onChange={draft.set} onSubmit={add} />
        <Btn label="Add" tone="primary" disabled={draft().trim().length === 0} onPress={add} />
      </View>
      <View class="flex-row">
        <Field testID="vocab-search" icon={ICONS.search} value={query()} placeholder="Search terms" onChange={query.set} />
      </View>
      <Scroll class="flex-1" contentClass="gap-2.5 pb-10">
        {suggestions().length > 0 ? (
          <Text class="text-xs font-medium text-ink-2">
            From your edits. Add saves the term and its sounds-like spelling.
          </Text>
        ) : null}
        <Each of={suggestions()} key={(item) => item.to}>
          {(item, index) => (
            <View class="flex-row items-center gap-2 rounded-xl border border-panel-line bg-panel px-5 py-3">
              <Text class="flex-1 text-sm text-ink">{`${item().from} → ${item().to}`}</Text>
              <Btn testID={`accept-${index()}`} label="Add" onPress={() => resolve(item().to, true)} />
              <Btn testID={`dismiss-${index()}`} label="Dismiss" tone="quiet" onPress={() => resolve(item().to, false)} />
            </View>
          )}
        </Each>
        {terms().length === 0 ? (
          <Text class="text-sm text-ink-3">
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
  const spellings = signal(props.term.soundsLike.join(", "));
  const save = () => {
    const term = text().trim();
    const renamed = term === props.term.term || succeeds(() => GemVoice.renameTerm(props.term.id, term));
    if (!renamed) return;
    if (attempt(() => GemVoice.setTermSoundsLike(props.term.id, parseSpellings(spellings()))) !== undefined) {
      editing.set(false);
    }
  };
  const startEditing = () => {
    text.set(props.term.term);
    spellings.set(props.term.soundsLike.join(", "));
    editing.set(true);
  };
  return (
    <View class="gap-2 rounded-xl border border-panel-line bg-panel px-5 py-3">
      {editing() ? (
        <View class="gap-2">
          <View class="flex-row items-center gap-2">
            <Field testID="vocab-name" value={text()} onChange={text.set} onSubmit={save} />
            <Btn label="Save" tone="primary" onPress={save} />
            <Btn label="Cancel" tone="quiet" onPress={() => editing.set(false)} />
          </View>
          <View class="flex-row">
            <Field
              testID="vocab-sounds-like"
              value={spellings()}
              placeholder="Sounds like, comma separated (e.g. ốc cà, o ca)"
              onChange={spellings.set}
              onSubmit={save}
            />
          </View>
        </View>
      ) : (
        <View class="flex-row items-center gap-3">
          <View class="flex-1 gap-1">
            <Text class="text-sm font-medium text-ink">{props.term.term}</Text>
            {props.term.soundsLike.length > 0 ? (
              <Text class="text-xs text-ink-3 line-clamp-1">
                {`Sounds like: ${props.term.soundsLike.join(", ")}`}
              </Text>
            ) : null}
          </View>
          {props.term.source === "hex" ? <Badge label="Hex" tone="violet" /> : null}
          <OnOff
            label={props.term.term}
            checked={props.term.enabled}
            onChange={(on) => attempt(() => GemVoice.setTermEnabled(props.term.id, on))}
          />
          <Btn testID={`vocab-edit-${props.term.id}`} label="Edit" tone="quiet" onPress={startEditing} />
          <Btn label="Remove" tone="danger" onPress={() => attempt(() => GemVoice.removeTerm(props.term.id))} />
        </View>
      )}
    </View>
  );
}
