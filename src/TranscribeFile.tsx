// Transcribe File: one audio or video file, in Vocabulary or Timestamps & Diarization mode.

import { Scroll, signal, Text, View } from "nsh";
import { GemVoice, type FileOutput } from "gemvoice-native";
import { baseName, duration, FILE_VIEWS, fileViews, type OutputTab, shownView, usd, withExtension } from "./format";
import { ICONS } from "./icons";
import { attempt, copyText, fail, inform, prefs, status } from "./state";
import { Badge, Btn, Card, Heading, Segmented } from "./ui";

type Mode = "vocabulary" | "diarization";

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
    const shown = shownView(output.mode, view());
    const chosen = FILE_VIEWS.find((v) => v.value === shown) ?? FILE_VIEWS[0];
    const suffix = chosen.value === "timed" ? "-timed" : "";
    const name = withExtension(output.sourceName, chosen.extension).replace(/\.(\w+)$/, `${suffix}.$1`);
    GemVoice.exportText(body(output, chosen.value), name)
      .then((saved) => {
        if (saved) inform(`Saved ${baseName(saved)}`);
      })
      .catch(fail);
  };
  return (
    <Scroll class="flex-1" contentClass="px-10 pt-2 pb-10 gap-5">
      <Heading
        title="Transcribe File"
        subtitle={`Audio or video: ${GemVoice.fileExtensions().join(", ")}. Large files upload through the Files API.`}
      />
      {prefs()?.tinyAsr ? (
        <Text class="text-sm text-amber-ink">TinyASR is for dictation only. Transcribing a file uploads its audio to Gemini.</Text>
      ) : null}
      <Card title="Source">
        <View class="flex-row items-center gap-3">
          <Text class="flex-1 line-clamp-1 text-sm font-medium text-ink">
            {path() ? baseName(path() ?? "") : "No file chosen"}
          </Text>
          <Btn label="Choose file..." tone="outline" onPress={pick} disabled={job().running} />
        </View>
        <Segmented
          options={[
            { value: "vocabulary", label: "Vocabulary" },
            { value: "diarization", label: "Timestamps & Diarization" },
          ]}
          value={mode()}
          onChange={(m) => mode.set(m)}
        />
        <Text class="text-xs text-ink-3">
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
          {job().running ? <Btn label="Cancel" tone="outline" onPress={() => GemVoice.cancelFile()} /> : null}
          {job().running ? (
            <Text class="text-sm text-ink-2 animate-pulse">{job().progress ?? "Working..."}</Text>
          ) : null}
        </View>
        {job().error ? <Text class="text-sm text-danger">{job().error ?? ""}</Text> : null}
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
  const shown = () => shownView(props.output.mode, props.view);
  const text = () => body(props.output, shown());
  return (
    <Card title={props.output.sourceName}>
      <View class="flex-row flex-wrap gap-2">
        <Badge label="File" tone="violet" />
        <Badge label={props.output.mode === "diarization" ? "Speakers" : "Vocabulary"} />
        {props.output.languageCode ? <Badge label={props.output.languageCode} /> : null}
        <Badge label={duration(props.output.durationMs)} />
        <Badge label={`${duration(props.output.latencyMs)} to text`} />
        {props.output.segments > 0 ? <Badge label={`${props.output.segments} segments`} /> : null}
        <Badge label={usd(props.output.costUsd)} />
        {props.output.truncated ? <Badge label="Truncated" tone="amber" /> : null}
      </View>
      {props.output.truncated ? (
        <Text class="text-xs leading-normal text-amber-ink">
          Gemini hit its output limit, so the end of this transcript is missing. Split the file into shorter parts.
        </Text>
      ) : null}
      <Segmented
        options={fileViews(props.output.mode)}
        value={shown()}
        onChange={props.onView}
      />
      <View class="max-h-96 rounded-lg border border-line bg-well p-4">
        <Scroll>
          <Text class="select-text font-mono text-sm text-ink">
            {text()}
          </Text>
        </Scroll>
      </View>
      <View class="flex-row gap-2">
        <Btn
          label="Copy"
          icon={ICONS.copy}
          onPress={() => copyText(text())}
        />
        <Btn label="Export..." onPress={() => props.onExport(props.output)} />
      </View>
    </Card>
  );
}
