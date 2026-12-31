// Settings owns one progress reader. Search and expansion never restart it.
import { cleanup, effect, signal, Text, View } from "nsh";
import { GemVoiceTiny, type TinyPack, type TinyStatus } from "gemvoice-native";
import { ICONS } from "./icons";
import { fail, prefs, status, succeeds, updatePrefs } from "./state";
import { Badge, Btn, Card, Field, Meter, Segmented } from "./ui";

const mb = (bytes: number) => (bytes / 1_000_000).toFixed(1) + " MB";

export function EngineChoice(props: { fill?: boolean }) {
  return (
    <Segmented
      fill={props.fill}
      options={[
        { value: "gemini", label: "Gemini" },
        { value: "tiny", label: "TinyASR (on device)" },
      ]}
      value={prefs()?.tinyAsr ? "tiny" : "gemini"}
      onChange={(value) => updatePrefs({ tinyAsr: value === "tiny" })}
    />
  );
}

export function EngineCard() {
  return (
    <Card title="Dictation engine">
      <EngineChoice fill />
      <Packs />
    </Card>
  );
}

function Packs() {
  const catalog = GemVoiceTiny.catalog();
  const state = signal<TinyStatus | null>(null);
  const busy = signal(false);
  const search = signal("");
  const all = signal(false);
  const selected = () => prefs()?.tinyLanguage ?? "";
  const installed = (p: TinyPack) => state()?.installed.includes(p.id) ?? false;
  const broken = (p: TinyPack) => state()?.incomplete.includes(p.id) ?? false;
  const contains = (p: TinyPack) => p.languages.some((l) => l.code === selected());
  const active = () => state()?.active;
  const percent = () => Math.min(100, Math.floor(100 * (state()?.done ?? 0) / (state()?.total || 1)));
  const list = () => {
    const q = search().trim().toLowerCase();
    return catalog.filter((p, i) => q
      ? p.languages.some((l) => [l.code, l.name, l.nativeName].some((s) => s.toLowerCase().includes(q)))
      : all() || i < 2 || installed(p) || broken(p) || active() === p.id);
  };
  let generation = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  const refresh = () => {
    if (closed) return;
    if (timer !== undefined) clearTimeout(timer);
    const request = ++generation;
    GemVoiceTiny.status().then((next) => {
      if (closed || request !== generation) return;
      state.set(next);
      if (next.active) timer = setTimeout(refresh, 250);
    }).catch(fail);
  };
  // A failed dictation can create the recovery WAV while Settings stays open.
  effect(() => {
    if (status().error?.startsWith("TinyASR:")) refresh();
  });
  refresh();
  cleanup(() => {
    closed = true;
    if (timer !== undefined) clearTimeout(timer);
  });
  const remove = (p: TinyPack) => {
    busy.set(true);
    GemVoiceTiny.remove(p.id).then(() => {
      if (contains(p)) updatePrefs({ tinyLanguage: "" });
    }).catch(fail).finally(() => {
      busy.set(false);
      refresh();
    });
  };
  const download = (p: TinyPack) => {
    if (succeeds(() => GemVoiceTiny.download(p.id))) refresh();
  };
  return (
    <View class="gap-3.5">
      <Text class="text-sm leading-normal text-ink-2">
        Dictation stays on this device. No API key or cloud fallback. Transcribe File still uses Gemini.
      </Text>
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-sm font-medium text-ink">Dictation language</Text>
        <Badge label={mb(state()?.disk ?? 0) + " on disk"} />
      </View>
      <View class="flex-row flex-wrap gap-2">
        <Btn label="Auto-detect" tone={!selected() ? "primary" : "quiet"} onPress={() => updatePrefs({ tinyLanguage: "" })} />
        <Each of={catalog.filter(installed).flatMap((p) => p.languages)} key={(l) => l.code}>
          {(lang) => (
            <Btn label={lang().name} tone={selected() === lang().code ? "primary" : "quiet"}
              onPress={() => updatePrefs({ tinyLanguage: lang().code })} />
          )}
        </Each>
      </View>
      {state() && !state()?.installed.length ? (
        <Text class="text-xs text-amber-ink">Download a pack to start. The first download includes 6.5 MB of shared files.</Text>
      ) : selected() && !catalog.some((p) => installed(p) && contains(p)) ? (
        <Text class="text-xs text-amber-ink">That language is missing. Choose an installed language or Auto-detect.</Text>
      ) : null}
      <Text class="text-xs leading-normal text-ink-3">
        Live starts immediately with one language. With several, Auto-detect listens first and checks again after release.
      </Text>
      <View class="flex-row items-center gap-3">
        <Field testID="tiny-search" icon={ICONS.search} value={search()} onChange={search.set} placeholder="Search languages or codes" />
        <Btn label={search() ? "Clear" : all() ? "Show fewer" : "Browse all"} tone="outline"
          onPress={() => search() ? search.set("") : all.set(!all())} />
      </View>
      {active() ? (
        <View class="flex-row items-center gap-3">
          <Text class="text-xs text-ink-2">{`${active()} · ${percent()}%`}</Text>
          <Meter percent={percent()} />
          <Btn label="Cancel download" tone="quiet" onPress={() => GemVoiceTiny.cancel()} />
        </View>
      ) : null}
      {state()?.error ? <Text class="text-xs text-amber-ink">{state()?.error ?? ""}</Text> : null}
      {list().length === 0 ? <Text class="text-sm text-ink-2">No languages found</Text> : null}
      <Each of={list()} key={(p) => p.id}>
        {(row) => (
          <View class="flex-row items-center gap-3 border-t border-line pt-3">
            <View class="flex-1 gap-1">
              <Text class="text-sm font-medium text-ink">{row().languages.map((l) => l.name).join(", ")}</Text>
              <Text class="text-xs text-ink-3">{row().id + " · " + mb(row().bytes)}</Text>
            </View>
            {installed(row()) ? <Badge label="Installed" tone="teal" /> : null}
            {installed(row()) || broken(row()) ? (
              <Btn label="Delete" testID={`tiny-remove-${row().id}`} tone="danger" disabled={busy() || !!active()}
                onPress={() => remove(row())} />
            ) : null}
            {!installed(row()) ? (
              <Btn label={broken(row()) ? "Repair" : "Download"} testID={`tiny-get-${row().id}`}
                disabled={!state() || busy() || !!active()} onPress={() => download(row())} />
            ) : null}
          </View>
        )}
      </Each>
      <Text class="text-xs leading-normal text-ink-3">
        Only the latest failed dictation is saved as last-failed.wav on this device. Escape cancels without saving.
      </Text>
      {state()?.recovery ? (
        <View class="flex-row">
          <Btn label="Show saved recording" tone="outline" onPress={() => GemVoiceTiny.showRecovery().catch(fail)} />
        </View>
      ) : null}
    </View>
  );
}
