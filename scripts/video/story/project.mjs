// The small project that the video works on, and what stands in for the world around it: programs that only
// print, a chart and a clip that the agents "make", and the settings eixo starts with.
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

/** A day as the table writes it, counted from today at Faro. The story happens today and tomorrow. */
const day = (offset) =>
  new Intl.DateTimeFormat("en-CA", { timeZone: "Europe/Lisbon" }).format(new Date(Date.now() + offset * 86_400_000));

/** High and low water at Faro on the two days of the story. */
const TABLE = [
  [`${day(0)}T03:52`, "high", 3.1],
  [`${day(0)}T09:58`, "low", 0.7],
  [`${day(0)}T16:14`, "high", 3.3],
  [`${day(0)}T22:21`, "low", 0.6],
  [`${day(1)}T04:14`, "high", 3.2],
  [`${day(1)}T10:26`, "low", 0.8],
  [`${day(1)}T16:41`, "high", 3.2],
  [`${day(1)}T22:49`, "low", 0.7],
];

/** The two months before, so the table is as long as a real one. */
function before() {
  const rows = [];
  const pad = (number) => String(number).padStart(2, "0");
  // A tide comes every 6 hours and 12.5 minutes, give or take.
  const step = (6 * 60 + 12.5) * 60_000;
  const end = Date.parse(`${day(0)}T00:00Z`);
  let high = false;
  for (let at = end - 2 * 60 * 60_000; rows.length < 240; at -= step, high = !high) {
    const time = new Date(at);
    const height = high ? 3.0 + 0.4 * Math.sin(at / 1.1e9) : 0.7 + 0.3 * Math.cos(at / 1.3e9);
    rows.unshift([
      `${time.getUTCFullYear()}-${pad(time.getUTCMonth() + 1)}-${pad(time.getUTCDate())}T${pad(time.getUTCHours())}:${pad(time.getUTCMinutes())}`,
      high ? "high" : "low",
      height.toFixed(1),
    ]);
  }
  return [...rows, ...TABLE];
}

export const FILES = {
  "README.md": "# tides\n\nTide tables for Faro.\n\n    python -m tides.tables\n",
  "data/faro.csv": `time,kind,height\n${before().map((row) => row.join(",")).join("\n")}\n`,
  "tides/__init__.py": "",
  "tides/tables.py": `"""High and low water at Faro, from the published table."""
import csv
from datetime import datetime
from pathlib import Path

TABLE = Path(__file__).parent.parent / "data" / "faro.csv"


def tides():
    with TABLE.open() as rows:
        return [(datetime.fromisoformat(r["time"]), r["kind"], float(r["height"])) for r in csv.DictReader(rows)]


if __name__ == "__main__":
    for time, kind, height in tides():
        print(f"{time:%d %b %H:%M}  {kind:<4}  {height:.1f} m")
`,
  "tests/test_tables.py": `from tides.tables import tides


def test_the_table_goes_on_until_tomorrow():
    assert tides()[-1][0] > tides()[-8][0]
`,
};

/** The clock as Claude writes it: fine in the morning, wrong after noon. */
export const CLOCK = `"""A tide clock: when is the next high tide?"""
from datetime import datetime

from tides.tables import tides

HALF_DAY = 12  # hours from one high tide to the next, roughly


def next_high(now):
    last = max(time for time, kind, _ in tides() if kind == "high" and time <= now)
    return f"{last.hour + HALF_DAY}:{last.minute:02d}"


if __name__ == "__main__":
    print("Next high tide:", next_high(datetime.now()))
`;

export const CLOCK_TEST = `from datetime import datetime

import pytest

from tides.clock import next_high
from tides.tables import tides

MORNINGS = [time for time, kind, _ in tides() if kind == "high" and time.hour < 12]


@pytest.mark.parametrize("high", MORNINGS)
def test_the_next_high_tide_is_half_a_day_later(high):
    assert next_high(high) == f"{high.hour + 12}:{high.minute:02d}"
`;

/** The quick fix: the hour is right, the day is not said. */
export const quickFix = (clock) =>
  clock.replace('return f"{last.hour + HALF_DAY}:{last.minute:02d}"', 'return f"{(last.hour + HALF_DAY) % 24}:{last.minute:02d}"');

/** The real fix: the next entry of the table, with its day. */
export const realFix = (clock) =>
  clock
    .replace("HALF_DAY = 12  # hours from one high tide to the next, roughly\n\n\n", "\n")
    .replace(
      /    last = max[^\n]*\n    return [^\n]*\n/u,
      `    coming = min(time for time, kind, _ in tides() if kind == "high" and time > now)
    day = "today" if coming.date() == now.date() else "tomorrow"
    return f"{coming:%H:%M} {day}"
`,
    );

/** What a long test run prints: one line per case. */
export function testLog(cases, extra = "") {
  const lines = [];
  for (let at = 0; at < cases; at++) {
    const hour = String(at % 24).padStart(2, "0");
    const minute = String((at * 7) % 60).padStart(2, "0");
    lines.push(`tests/test_clock.py::test_the_next_high_tide_is_half_a_day_later[${hour}:${minute}-${at}] PASSED`);
  }
  return `${lines.join("\n")}\n${extra}\n${"=".repeat(22)} ${cases} passed in 0.84s ${"=".repeat(22)}\n`;
}

const tideAt = (hours) => 1.95 + 1.3 * Math.cos(((hours - 16.23) / 12.42) * 2 * Math.PI);

/** The chart of the two high tides, as an SVG. `now` in hours puts a marker on the curve. */
function chartSvg(now = null) {
  const [width, height, left, right, top, bottom] = [1200, 620, 90, 40, 70, 80];
  const x = (hours) => left + ((hours - 0) / 30) * (width - left - right);
  const y = (metres) => height - bottom - (metres / 4) * (height - top - bottom);
  let path = "";
  for (let hours = 0; hours <= 30; hours += 0.1) path += `${path ? "L" : "M"}${x(hours).toFixed(1)},${y(tideAt(hours)).toFixed(1)}`;
  const area = `${path}L${x(30)},${y(0)}L${x(0)},${y(0)}Z`;
  const grid = [0, 1, 2, 3, 4]
    .map((metres) => `<line x1="${left}" x2="${width - right}" y1="${y(metres)}" y2="${y(metres)}" stroke="#243047"/><text x="${left - 14}" y="${y(metres) + 6}" text-anchor="end">${metres} m</text>`)
    .join("");
  const hoursAxis = [0, 6, 12, 18, 24, 30]
    .map((hours) => `<text x="${x(hours)}" y="${height - bottom + 34}" text-anchor="middle">${String(hours % 24).padStart(2, "0")}:00${hours >= 24 ? " +1" : ""}</text>`)
    .join("");
  const high = (hours, label) =>
    `<line x1="${x(hours)}" x2="${x(hours)}" y1="${y(tideAt(hours))}" y2="${y(0)}" stroke="#7aa2ff" stroke-dasharray="6 6"/><circle cx="${x(hours)}" cy="${y(tideAt(hours))}" r="9" fill="#7aa2ff"/><text x="${x(hours)}" y="${y(tideAt(hours)) - 20}" text-anchor="middle" fill="#e8ecf4" font-size="24" font-weight="700">${label}</text>`;
  const marker =
    now === null
      ? ""
      : `<line x1="${x(now)}" x2="${x(now)}" y1="${top}" y2="${y(0)}" stroke="#ffb454" stroke-width="3"/><circle cx="${x(now)}" cy="${y(tideAt(now))}" r="11" fill="#ffb454"/>`;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" font-family="DejaVu Sans, sans-serif" font-size="19" fill="#8a93a6">
<rect width="${width}" height="${height}" rx="18" fill="#0f1420"/>
<text x="${left}" y="44" fill="#e8ecf4" font-size="26" font-weight="700">High tide at Faro</text>
${grid}${hoursAxis}
<path d="${area}" fill="#7aa2ff" fill-opacity="0.14"/>
<path d="${path}" fill="none" stroke="#7aa2ff" stroke-width="4"/>
${high(16.23, "16:14")}${high(28.23, "04:14 tomorrow")}${marker}
</svg>`;
}

/** Draws the chart and the clip of the clock into `dir`: a PNG and a short MP4. */
export function assets(dir) {
  NodeFS.mkdirSync(dir, { recursive: true });
  const render = (svg, file) => {
    NodeFS.writeFileSync(`${file}.svg`, svg);
    execFileSync("rsvg-convert", ["-o", file, `${file}.svg`]);
    NodeFS.rmSync(`${file}.svg`);
  };
  render(chartSvg(), NodePath.join(dir, "tides.png"));
  const frames = NodePath.join(dir, "frames");
  NodeFS.mkdirSync(frames, { recursive: true });
  const count = 36;
  for (let at = 0; at < count; at++) render(chartSvg(14 + (at / (count - 1)) * 15), NodePath.join(frames, `${String(at).padStart(3, "0")}.png`));
  execFileSync("ffmpeg", ["-y", "-loglevel", "error", "-framerate", "12", "-i", NodePath.join(frames, "%03d.png"),
    "-pix_fmt", "yuv420p", "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", NodePath.join(dir, "clock.mp4")]);
  NodeFS.rmSync(frames, { recursive: true });
}

/** Programs that only say what the real ones would. None of them changes anything. */
export const PROGRAMS = {
  // So that eixo finds the harnesses "installed".
  claude: "#!/bin/sh\nexit 0\n",
  codex: "#!/bin/sh\nexit 0\n",
  agy: "#!/bin/sh\nexit 0\n",
  pi: "#!/bin/sh\nexit 0\n",
  opencode: "#!/bin/sh\nexit 0\n",
  // Takes the password as sudo does, through the program that eixo names, checks nothing and runs the command
  // as the same user. In the video that command is the `pacman` below.
  sudo: `#!/bin/sh
"$SUDO_ASKPASS" "[sudo] password for you:" >/dev/null || { echo "sudo: no password" >&2; exit 1; }
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
exec "$@"
`,
  pacman: `#!/bin/sh
echo "resolving dependencies..."
echo "Packages (1) ffmpeg-2:8.0.1-3"
echo "Total Installed Size:  41.07 MiB"
echo ":: Processing package changes..."
echo "(1/1) installing ffmpeg"
`,
  // What eixo runs when an executor is clicked: it asks the recording for a pane, as a multiplexer would be asked.
  "open-pane": `#!/bin/sh
printf '%s\\t%s\\t%s\\t%s\\n' "$1" "$EIXO_SUBAGENT_ID" "$EIXO_BG_LABEL" "$EIXO_SUBAGENT_COMMAND" >> "$EIXO_VIDEO_ROOT/panes.tsv"
[ "$1" = ended ] || echo open
`,
};

/**
 * What is in `settings.json` before the story starts: the executors of a team are Pi with a local model, and a
 * hook shows them in panes. With `subagent_hook_auto` the hook also hears of an executor when it starts: the
 * recording gets its pane ready then, and brings it up when it is clicked.
 */
export const settings = (bin) => ({
  team_executor: { driver: "pi", model: "inkling-2-mini" },
  subagent_hook: `${bin}/open-pane {action}`,
  subagent_hook_auto: true,
  team_auto_open_panes: 3,
});

/** What the agent changes in `settings.json` when asked to make eixo the user's own. */
export function restyled(before) {
  return {
    ...before,
    theme: "paper",
    bar: [
      "{team} {harness} {:orange}[{model} {effort}]",
      "{folder} {branch}",
      "{context}",
      "{tides}",
      "{fill}",
      { text: "[?]", click: "help" },
    ],
  };
}

/** The plugin that the agent writes: the next tide in the bar, and `/tides` with a card of those to come. */
export const TIDES_PLUGIN = `-- The tides at Faro, from the table of the project: {tides} in the bar, and /tides.
local tides = {}

local function load()
  tides = {}
  local file = io.open((eixo.session().cwd or ".") .. "/data/faro.csv")
  if not file then return end
  for line in file:lines() do
    local y, m, d, h, min, kind, height = line:match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+),(%a+),([%d.]+)")
    if y then
      local at = os.time({ year = tonumber(y), month = tonumber(m), day = tonumber(d), hour = tonumber(h), min = tonumber(min) })
      if at > os.time() then
        tides[#tides + 1] = { at = at, kind = kind, height = tonumber(height) }
      end
    end
  end
  file:close()
end

local function show()
  load()
  local coming = tides[1]
  if not coming then return eixo.bar(nil) end
  local arrow = coming.kind == "high" and "▲ " or "▼ "
  eixo.bar({ { arrow, "cyan" }, { coming.kind .. " tide ", "muted" }, { os.date("%H:%M", coming.at), "accent bold" } }, { click = "/tides" })
end

eixo.command({
  name = "tides",
  description = "The next tides at Faro",
  run = function()
    eixo.open(function()
      local rows = {}
      for i = 1, math.min(#tides, 6) do
        local tide = tides[i]
        rows[#rows + 1] = {
          label = os.date("%a %H:%M", tide.at),
          gauge = math.floor(tide.height / 4 * 100),
          note = string.format("%s · %.1f m", tide.kind, tide.height),
          color = tide.kind == "high" and "cyan" or "blue",
        }
      end
      return { title = "Tides at Faro", badge = { #tides .. " to come", "muted" }, rows = rows }
    end)
  end,
})

eixo.every(60, show)
eixo.on("session.changed", show)
show()
`;

/** The light theme that the agent writes when asked to. */
export const PAPER = {
  base: "terminal",
  light: true,
  colors: {
    bg: "#f7f4ec",
    surface: "#efeadd",
    surface_alt: "#e4dcc9",
    fg: "#2b2a27",
    fg_bright: "#11100e",
    fg_soft: "#55524b",
    muted: "#8d887c",
    border: "#c9c1ae",
    accent: "#2f6fde",
    accent_fg: "#ffffff",
    selection_bg: "#d7e3fb",
    selection_fg: "#11100e",
    empty_bar: "#d8d1bf",
    red: "#c8322f",
    yellow: "#a36a00",
    orange: "#c2570c",
    green: "#2f7d3b",
    cyan: "#0f7b86",
    blue: "#2f6fde",
    magenta: "#8b3fc4",
  },
};
