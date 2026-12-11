// Small styled building blocks over nsh's unstyled base components.

import { Text, View, type JSX } from "nsh";
import { Button, Input, Switch } from "nsh/base";

/** A page title with an optional line under it. */
export function Heading(props: { title: string; subtitle?: string }) {
  return (
    <View class="mb-4 gap-1">
      <Text class="text-2xl font-semibold text-zinc-900 dark:text-zinc-100">{props.title}</Text>
      {props.subtitle ? <Text class="text-sm text-zinc-500 dark:text-zinc-400">{props.subtitle}</Text> : null}
    </View>
  );
}

/** A rounded panel grouping one topic. */
export function Card(props: { title?: string; children?: JSX.Element; class?: string }) {
  return (
    <View
      class={`gap-3 rounded-xl border border-zinc-200 bg-white p-4 dark:border-zinc-700 dark:bg-zinc-800 ${props.class ?? ""}`}
    >
      {props.title ? (
        <Text class="text-xs font-semibold uppercase tracking-wide text-zinc-500 dark:text-zinc-400">{props.title}</Text>
      ) : null}
      {props.children}
    </View>
  );
}

/** Button looks. */
export type Tone = "primary" | "plain" | "danger" | "quiet";

const TONES: Record<Tone, string> = {
  primary: "bg-violet-600 hover:bg-violet-500 active:bg-violet-700 text-white",
  plain:
    "bg-zinc-100 hover:bg-zinc-200 active:bg-zinc-300 text-zinc-900 dark:bg-zinc-700 dark:hover:bg-zinc-600 dark:text-zinc-100",
  danger: "bg-red-50 hover:bg-red-100 text-red-700 dark:bg-red-950 dark:text-red-300",
  quiet: "hover:bg-zinc-100 text-zinc-600 dark:hover:bg-zinc-700 dark:text-zinc-300",
};

/** A labelled button. */
export function Btn(props: { label: string; onPress: () => void; tone?: Tone; disabled?: boolean; testID?: string }) {
  return (
    <Button
      testID={props.testID}
      disabled={props.disabled}
      onPress={props.onPress}
      class={`items-center justify-center rounded-lg px-3 py-1.5 disabled:opacity-40 ${TONES[props.tone ?? "plain"]}`}
    >
      <Text class="text-sm font-medium">{props.label}</Text>
    </Button>
  );
}

/** A small colored label. */
export function Badge(props: { label: string; tone?: "violet" | "zinc" | "green" | "amber" | "red" }) {
  const colors: Record<string, string> = {
    violet: "bg-violet-100 text-violet-700 dark:bg-violet-900 dark:text-violet-200",
    zinc: "bg-zinc-100 text-zinc-600 dark:bg-zinc-700 dark:text-zinc-300",
    green: "bg-emerald-100 text-emerald-700 dark:bg-emerald-900 dark:text-emerald-200",
    amber: "bg-amber-100 text-amber-800 dark:bg-amber-900 dark:text-amber-200",
    red: "bg-red-100 text-red-700 dark:bg-red-900 dark:text-red-200",
  };
  return (
    <View class={`rounded-md px-1.5 py-0.5 ${colors[props.tone ?? "zinc"]}`}>
      <Text class="text-xs font-medium">{props.label}</Text>
    </View>
  );
}

/** A labelled on / off switch on one row. */
export function Toggle(props: { label: string; hint?: string; checked: boolean; onChange: (on: boolean) => void }) {
  return (
    <View class="flex-row items-center justify-between gap-4">
      <View class="flex-1 gap-0.5">
        <Text class="text-sm text-zinc-900 dark:text-zinc-100">{props.label}</Text>
        {props.hint ? <Text class="text-xs text-zinc-500 dark:text-zinc-400">{props.hint}</Text> : null}
      </View>
      <Switch
        accessibilityLabel={props.label}
        checked={props.checked}
        onChange={(e) => props.onChange(e.checked)}
        class="h-6 w-10 flex-row items-center justify-start rounded-full bg-zinc-300 p-0.5 checked:justify-end checked:bg-violet-600 dark:bg-zinc-600"
        thumbClass="h-5 w-5 rounded-full bg-white shadow"
      />
    </View>
  );
}

/** One choice among a few, drawn as a segmented row of buttons. */
export function Segmented<T extends string | number>(props: {
  options: readonly { value: T; label: string }[];
  value: T | null | undefined;
  onChange: (value: T) => void;
}) {
  return (
    <View class="flex-row gap-1 rounded-lg bg-zinc-100 p-1 dark:bg-zinc-900">
      {props.options.map((option) => (
        <Button
          selected={props.value === option.value}
          onPress={() => props.onChange(option.value)}
          class="rounded-md px-3 py-1 selected:bg-white selected:shadow dark:selected:bg-zinc-700"
        >
          <Text class="text-sm text-zinc-800 dark:text-zinc-100">{option.label}</Text>
        </Button>
      ))}
    </View>
  );
}

/** A single-line text field. */
export function Field(props: {
  value: string;
  placeholder?: string;
  masked?: boolean;
  testID?: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
}) {
  return (
    <Input
      testID={props.testID}
      value={props.value}
      placeholder={props.placeholder}
      masked={props.masked}
      autoCorrect={false}
      onChange={(e) => props.onChange(e.value)}
      onSubmit={() => props.onSubmit?.()}
      class="flex-1 rounded-lg border border-zinc-300 bg-white px-3 py-1.5 text-sm text-zinc-900 placeholder:text-zinc-400 dark:border-zinc-600 dark:bg-zinc-900 dark:text-zinc-100"
    />
  );
}

/** A horizontal bar filled `percent` of its width. */
export function Meter(props: { percent: number; tone?: "violet" | "red" }) {
  return (
    <View class="h-2 flex-1 overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-700">
      <View
        class={props.tone === "red" ? "h-2 rounded-full bg-red-500" : "h-2 rounded-full bg-violet-500"}
        style={{ width: `${props.percent}%` }}
      />
    </View>
  );
}

/** A label on the left and its value on the right. */
export function Pair(props: { label: string; value: string }) {
  return (
    <View class="flex-row justify-between gap-2">
      <Text class="text-sm text-zinc-500 dark:text-zinc-400">{props.label}</Text>
      <Text class="text-sm text-zinc-900 dark:text-zinc-100">{props.value}</Text>
    </View>
  );
}
