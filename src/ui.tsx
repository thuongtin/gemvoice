// Small styled building blocks over nsh's unstyled base components, in the Quiet Graphite look:
// the colors are the theme tokens of `nsh.json` (`bg-panel`, `text-ink-2`, `bg-gem`, ...). Text uses
// the system font; corners stay small and borders are hairlines.

import { Image, Text, View, type ImageAsset, type JSX, type ViewRef } from "nsh";
import { Button, Input, Switch } from "nsh/base";
/** An SVG icon at its own size. */
export function Icon(props: { src: ImageAsset; size?: number }) {
  const size = props.size ?? props.src.size.width;
  return <Image src={props.src} style={{ width: size, height: size }} />;
}

/** A page title, a line under it and, on the right, whatever the page puts there. */
export function Heading(props: { title: string; subtitle?: string; children?: JSX.Element }) {
  return (
    <View class="flex-row flex-wrap items-center justify-between gap-4">
      <View class="min-w-[260px] flex-1 gap-1">
        <Text class="text-[28px] font-semibold tracking-tight text-ink">
          {props.title}
        </Text>
        {props.subtitle ? <Text class="text-sm text-ink-2">{props.subtitle}</Text> : null}
      </View>
      {props.children ?? null}
    </View>
  );
}

/** A small uppercase label over a group. */
export function Eyebrow(props: { label: string }) {
  return <Text class="text-xs font-semibold uppercase tracking-widest text-ink-3">{props.label}</Text>;
}

/** A rounded panel grouping one topic. */
export function Card(props: { title?: string; aside?: JSX.Element; children?: JSX.Element; class?: string }) {
  return (
    <View class={`gap-3.5 rounded-xl border border-panel-line bg-panel p-6 ${props.class ?? ""}`}>
      {props.title ? (
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-[17px] font-semibold text-ink">
            {props.title}
          </Text>
          {props.aside ?? null}
        </View>
      ) : null}
      {props.children}
    </View>
  );
}

/** Button looks: the teal call to action, a filled secondary, an outline, a quiet outline and a red outline. */
export type Tone = "primary" | "plain" | "outline" | "quiet" | "danger";

const TONES: Record<Tone, { box: string; text: string }> = {
  primary: { box: "bg-gem hover:bg-gem/90 active:bg-gem/80", text: "font-semibold text-on-gem" },
  plain: { box: "border border-edge bg-chip hover:bg-pick active:bg-pick", text: "font-medium text-ink" },
  outline: { box: "border border-edge hover:bg-chip active:bg-pick", text: "font-medium text-ink" },
  quiet: { box: "border border-pick hover:bg-chip active:bg-pick", text: "font-medium text-chip-ink" },
  danger: { box: "border border-danger-line hover:bg-danger-bg active:bg-danger-bg", text: "font-medium text-danger" },
};

/** A labelled button, 40 points tall (`large`: 44), with an optional icon before the label. */
export function Btn(props: {
  label: string;
  onPress: () => void;
  tone?: Tone;
  icon?: ImageAsset;
  large?: boolean;
  disabled?: boolean;
  testID?: string;
}) {
  const tone = () => TONES[props.tone ?? "plain"];
  return (
    <Button
      testID={props.testID}
      disabled={props.disabled}
      onPress={props.onPress}
      class={`flex-row items-center justify-center gap-2 disabled:opacity-40 ${
        props.large ? "h-11 rounded-[10px] px-5" : "h-10 rounded-lg px-4"
      } ${tone().box}`}
    >
      {props.icon ? <Icon src={props.icon} /> : null}
      <Text class={`${props.large ? "text-sm" : "text-[13px]"} ${tone().text}`}>{props.label}</Text>
    </Button>
  );
}

/** A square 44 point button showing only an icon, named for assistive tech. */
export function IconBtn(props: {
  label: string; icon: ImageAsset; onPress: () => void; tone?: "plain" | "danger"; disabled?: boolean;
}) {
  return (
    <Button
      accessibilityLabel={props.label}
      disabled={props.disabled}
      onPress={props.onPress}
      class={
        props.tone === "danger"
          ? "h-11 w-11 items-center justify-center rounded-lg border border-pick hover:bg-danger-bg"
          : "h-11 w-11 items-center justify-center rounded-lg border border-pick bg-chip hover:bg-pick"
      }
    >
      <Icon src={props.icon} />
    </Button>
  );
}

/** Badge colors: teal for dictation and good news, violet for files, amber for warnings. */
export type BadgeTone = "teal" | "violet" | "amber" | "danger" | "chip";

const BADGES: Record<BadgeTone, { box: string; text: string }> = {
  teal: { box: "bg-teal-bg", text: "font-medium text-teal-ink" },
  violet: { box: "bg-violet-bg", text: "font-medium text-violet-ink" },
  amber: { box: "bg-amber-bg", text: "font-medium text-amber-ink" },
  danger: { box: "bg-danger-bg", text: "font-medium text-danger" },
  chip: { box: "bg-chip", text: "text-chip-ink" },
};

/** A small rounded label. */
export function Badge(props: { label: string; tone?: BadgeTone }) {
  const tone = () => BADGES[props.tone ?? "chip"];
  return (
    <View class={`rounded-full px-2.5 py-1 ${tone().box}`}>
      <Text class={`text-xs ${tone().text}`}>{props.label}</Text>
    </View>
  );
}

/** A colored dot, as status lines and pills start with. */
export function Dot(props: { tone: "gem" | "amber" | "rec" }) {
  const color = () => (props.tone === "gem" ? "bg-gem" : props.tone === "amber" ? "bg-amber-ink" : "bg-rec");
  return <View class={`h-2 w-2 rounded-full ${color()}`} />;
}

/** A keyboard key, drawn raised. */
export function Keycap(props: { label: string; large?: boolean }) {
  return (
    <View
      class={`rounded-lg border border-b-2 border-edge bg-chip ${props.large ? "px-3 py-0.5" : "px-4 py-1.5"}`}
    >
      <Text class={`font-semibold text-ink ${props.large ? "text-[26px]" : "text-lg"}`}>
        {props.label}
      </Text>
    </View>
  );
}

/** A labelled on / off switch on one row. */
export function Toggle(props: { label: string; hint?: string; checked: boolean; onChange: (on: boolean) => void }) {
  return (
    <View class="min-h-11 flex-row items-center justify-between gap-3.5">
      <View class="flex-1 gap-1">
        <Text class="text-sm font-medium text-ink">{props.label}</Text>
        {props.hint ? <Text class="text-xs leading-normal text-ink-3">{props.hint}</Text> : null}
      </View>
      <OnOff label={props.label} checked={props.checked} onChange={props.onChange} />
    </View>
  );
}

/** The bare 44x26 switch, for rows that lay out their own label. */
export function OnOff(props: { label: string; checked: boolean; onChange: (on: boolean) => void }) {
  return (
    <Switch
      accessibilityLabel={props.label}
      checked={props.checked}
      onChange={(e) => props.onChange(e.checked)}
      class="h-[26px] w-11 flex-row items-center justify-start rounded-full bg-pick p-[3px] checked:justify-end checked:bg-gem"
      thumbClass={props.checked ? "h-5 w-5 rounded-full bg-on-gem" : "h-5 w-5 rounded-full bg-ink-2"}
    />
  );
}

/** One choice among a few, drawn as a segmented row; `fill` stretches the segments to equal widths. */
export function Segmented<T extends string | number>(props: {
  options: readonly { value: T; label: string }[];
  value: T | null | undefined;
  onChange: (value: T) => void;
  fill?: boolean;
}) {
  return (
    <View class={`flex-row gap-1 rounded-xl border border-pick bg-well p-1 ${props.fill ? "" : "self-start"}`}>
      {props.options.map((option) => (
        <Button
          selected={props.value === option.value}
          onPress={() => props.onChange(option.value)}
          class={`h-[34px] items-center justify-center rounded-lg px-3.5 hover:bg-chip selected:bg-pick ${
            props.fill ? "flex-1" : ""
          }`}
        >
          <Text class={`text-[13px] font-medium ${props.value === option.value ? "text-white" : "text-ink-2"}`}>
            {option.label}
          </Text>
        </Button>
      ))}
    </View>
  );
}

/** A single-line text field, with an optional icon inside on the left. It grows with flex-1, so place it in a row. */
export function Field(props: {
  value: string;
  placeholder?: string;
  masked?: boolean;
  icon?: ImageAsset;
  testID?: string;
  /** Return reports `onSubmit` and keeps the focus, for a field that takes one entry after another. */
  keepFocus?: boolean;
  ref?: (node: ViewRef) => void;
  onChange: (value: string) => void;
  onSubmit?: () => void;
}) {
  const input = (box: string) => (
    <Input
      ref={props.ref}
      testID={props.testID}
      submitBehavior={props.keepFocus ? "submit" : undefined}
      value={props.value}
      placeholder={props.placeholder}
      masked={props.masked}
      autoCorrect={false}
      onChange={(e) => props.onChange(e.value)}
      onSubmit={() => props.onSubmit?.()}
      class={`${box} text-sm text-ink placeholder:text-ink-3 caret-gem`}
    />
  );
  return props.icon ? (
    <View class="h-11 flex-1 flex-row items-center gap-2.5 rounded-[10px] border border-pick bg-well px-3.5">
      <Icon src={props.icon} />
      {input("h-10 flex-1")}
    </View>
  ) : (
    input("h-11 flex-1 rounded-[10px] border border-pick bg-well px-3.5")
  );
}

/** A horizontal bar filled `percent` of its width. */
export function Meter(props: { percent: number; tone?: "gem" | "rec" }) {
  return (
    <View class="h-2 flex-1 overflow-hidden rounded-full bg-well">
      <View
        class={props.tone === "rec" ? "h-2 rounded-full bg-rec" : "h-2 rounded-full bg-gem"}
        style={{ width: `${props.percent}%` }}
      />
    </View>
  );
}

/** A label over a big number, with an optional icon on the left, as Home's totals show. */
export function Stat(props: { label: string; value: string; icon?: ImageAsset }) {
  return (
    <View class="flex-1 flex-row items-center gap-4 rounded-xl border border-panel-line bg-panel px-5 py-4">
      {props.icon ? <Icon src={props.icon} /> : null}
      <View class="flex-1 gap-0.5">
        <Text class="text-xs text-ink-3">{props.label}</Text>
        <Text class="text-2xl font-semibold tracking-tight text-ink">{props.value}</Text>
      </View>
    </View>
  );
}
