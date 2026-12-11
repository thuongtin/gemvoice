// Transcribe File: one audio or video file, in Vocabulary or Timestamps & Diarization mode.

import { Scroll, signal, Text, View } from "nsh";
import { GemVoice, type FileOutput } from "gemvoice-native";
import { baseName, duration, usd, withExtension } from "./format";
import { attempt, fail, inform, status } from "./state";
import { Badge, Btn, Card, Heading, Segmented } from "./ui";

type Mode = "vocabulary" | "diarization";
type OutputTab = "text" | "timed" | "srt" | "json";

const VIEWS: readonly { value: OutputTab; label: string; extension: string }[] = [
  { value: "text", label: "Text", extension: "txt" },
  { value: "timed", label: "Timestamps", extension: "txt" },
  { value: "srt", label: "SRT", extension: "srt" },
  { value: "json", label: "JSON", extension: "json" },
];

function body(output: FileOutput, view: OutputTab): string {
  switch (view) {
    case "timed":
      return output.timedText || output.text;
    case "srt":
      return output.srt;
    case "json":
      return output.json;
    default:
      return output.text;
  }
}

export function TranscribeFile() {
  const path = signal<string | null>(null);
  const mode = signal<Mode>("vocabulary");
  const view = signal<OutputTab>("text");
  const job = () => status().file;
  const pick = () => {
    GemVoice.pickAudioFile()
      .then((picked) => {
        if (picked) path.set(picked);
      })
      .catch(fail);
  };
  const start = () => {
    const file = path();
    if (file) attempt(() => GemVoice.transcribeFile(file, mode() === "diarization"));
  };
  const exportResult = (output: FileOutput) => {
    const chosen = VIEWS.find((v) => v.value === view()) ?? VIEWS[0];
    const suffix = chosen.value === "timed" ? "-timed" : "";
    const name = withExtension(output.sourceName, chosen.extension).replace(/\.(\w+)$/, `${suffix}.$1`);
    GemVoice.exportText(body(output, chosen.value), name)
      .then((saved) => {
        if (saved) inform(`Saved ${baseName(saved)}`);
      })
      .catch(fail);
  };
  return (
    <Scroll class="flex-1" contentClass="p-6 gap-4">
      <Heading
        title="Transcribe File"
        subtitle={`Audio or video: ${GemVoice.fileExtensions().join(", ")}. Large files upload through the Files API.`}
      />
      <Card title="Source">
        <View class="flex-row items-center gap-3">
          <Text class="flex-1 text-sm text-zinc-900 dark:text-zinc-100">
            {path() ? baseName(path() ?? "") : "No file chosen"}
          </Text>
          <Btn label="Choose file..." onPress={pick} disabled={job().running} />
        </View>
        <Segmented
          options={[
            { value: "vocabulary", label: "Vocabulary" },
            { value: "diarization", label: "Timestamps & Diarization" },
          ]}
          value={mode()}
          onChange={(m) => mode.set(m)}
        />
        <Text class="text-xs text-zinc-500 dark:text-zinc-400">
          {mode() === "vocabulary"
            ? "Uses your enabled vocabulary terms for better spelling. No timestamps."
            : "Adds timestamps and speaker labels. gemini-transcribe-1 ignores vocabulary in this mode."}
        </Text>
        <View class="flex-row items-center gap-2">
          <Btn
            label="Transcribe"
            tone="primary"
            disabled={!path() || job().running}
            onPress={start}
          />
          {job().running ? <Btn label="Cancel" onPress={() => GemVoice.cancelFile()} /> : null}
          {job().running ? (
            <Text class="text-sm text-zinc-500 dark:text-zinc-400 animate-pulse">{job().progress ?? "Working..."}</Text>
          ) : null}
        </View>
        {job().error ? <Text class="text-sm text-red-600 dark:text-red-400">{job().error ?? ""}</Text> : null}
      </Card>
      {job().result ? <Result output={job().result as FileOutput} view={view()} onView={view.set} onExport={exportResult} /> : null}
    </Scroll>
  );
}

function Result(props: {
  output: FileOutput;
  view: OutputTab;
  onView: (view: OutputTab) => void;
  onExport: (output: FileOutput) => void;
}) {
  const text = () => body(props.output, props.view);
  return (
    <Card title={props.output.sourceName}>
      <View class="flex-row flex-wrap gap-2">
        <Badge label={props.output.mode === "diarization" ? "Speakers" : "Vocabulary"} tone="violet" />
        {props.output.languageCode ? <Badge label={props.output.languageCode} /> : null}
        <Badge label={duration(props.output.durationMs)} />
        <Badge label={`${duration(props.output.latencyMs)} to text`} />
        {props.output.segments > 0 ? <Badge label={`${props.output.segments} segments`} /> : null}
        <Badge label={usd(props.output.costUsd)} tone="green" />
        {props.output.truncated ? <Badge label="Truncated" tone="red" /> : null}
      </View>
      {props.output.truncated ? (
        <Text class="text-xs text-red-600 dark:text-red-400">
          Gemini hit its output limit, so the end of this transcript is missing. Split the file into shorter parts.
        </Text>
      ) : null}
      <Segmented
        options={props.output.mode === "diarization" ? VIEWS : VIEWS.filter((v) => v.value === "text" || v.value === "json")}
        value={props.view}
        onChange={props.onView}
      />
      <View class="max-h-96 rounded-lg bg-zinc-50 p-3 dark:bg-zinc-900">
        <Scroll>
          <Text class="select-text font-mono text-sm text-zinc-900 dark:text-zinc-100">
            {text()}
          </Text>
        </Scroll>
      </View>
      <View class="flex-row gap-2">
        <Btn
          label="Copy"
          onPress={() => {
            if (GemVoice.copy(text())) inform("Copied");
          }}
        />
        <Btn label="Export..." onPress={() => props.onExport(props.output)} />
      </View>
    </Card>
  );
}
