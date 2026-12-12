#!/bin/zsh
# Builds the sample projects the site's screenshots show, in <dir>:
#   tidewater  TypeScript, on main with uncommitted changes, plus worktrees fog-warnings and pilot-boats
#   lantern    Rust, on main, plus the worktree dim-at-dawn
# and a shell whose terminal opens on a git log and diff of tidewater.
# Usage: sample.sh <dir>
set -euo pipefail
D=${1:?usage: sample.sh <dir>}
rm -rf "$D"; mkdir -p "$D/wt" "$D/zd" "$D/bin"
D=$(cd "$D" && pwd -P)
g() { git -c user.name=Harbour -c user.email=harbour@example.com -c init.defaultBranch=main "$@"; }

mkdir -p "$D/tidewater/src/lib" "$D/tidewater/src/routes"; cd "$D/tidewater"
cat > package.json <<'EOF'
{
  "name": "tidewater",
  "private": true,
  "type": "module",
  "scripts": { "start": "node --watch src/main.ts" }
}
EOF
cat > README.md <<'EOF'
# Tidewater

Berths for the harbour, by depth and the tide.
EOF
cat > src/lib/tides.ts <<'EOF'
// Tide tables for the harbour, read from the station feed and cached per day.

export interface Tide {
  at: Date;
  height: number; // metres above chart datum
  kind: "high" | "low";
}

const cache = new Map<string, Tide[]>();

export async function tidesFor(station: string, day: Date): Promise<Tide[]> {
  const key = `${station}:${day.toISOString().slice(0, 10)}`;
  const hit = cache.get(key);
  if (hit) return hit;
  const res = await fetch(`https://feeds.example.com/tides/${station}?day=${key.split(":")[1]}`);
  if (!res.ok) throw new Error(`station ${station}: ${res.status}`);
  const rows: { t: string; h: number }[] = await res.json();
  const tides = rows.map((r, i) => ({
    at: new Date(r.t),
    height: r.h,
    kind: i % 2 === 0 ? "high" : "low",
  })) as Tide[];
  cache.set(key, tides);
  return tides;
}

export function nextTide(tides: Tide[], now = new Date()): Tide | undefined {
  return tides.find((t) => t.at > now);
}
EOF
cat > src/routes/berths.ts <<'EOF'
import { tidesFor, nextTide } from "../lib/tides";

export interface Berth {
  id: string;
  depth: number; // metres at chart datum
  vessel?: string;
}

/** Whether a vessel drawing `draft` metres can sit in the berth at the next tide. */
export async function fits(berth: Berth, draft: number, station = "harbour-east") {
  const tides = await tidesFor(station, new Date());
  const next = nextTide(tides);
  if (!next) return false;
  return berth.depth + next.height >= draft;
}

export function free(berths: Berth[]): Berth[] {
  return berths.filter((b) => !b.vessel);
}
EOF
g init -q && g add -A && g commit -qm "Berths and tide tables"

# The uncommitted changes the review shows.
g apply <<'EOF'
--- a/src/lib/tides.ts
+++ b/src/lib/tides.ts
@@ -7,6 +7,7 @@ export interface Tide {
 }

 const cache = new Map<string, Tide[]>();
+const DAY = 24 * 60 * 60 * 1000;

 export async function tidesFor(station: string, day: Date): Promise<Tide[]> {
   const key = `${station}:${day.toISOString().slice(0, 10)}`;
@@ -21,6 +22,7 @@ export async function tidesFor(station: string, day: Date): Promise<Tide[]> {
     kind: i % 2 === 0 ? "high" : "low",
   })) as Tide[];
   cache.set(key, tides);
+  setTimeout(() => cache.delete(key), DAY);
   return tides;
 }

--- a/src/routes/berths.ts
+++ b/src/routes/berths.ts
@@ -7,13 +7,14 @@ export interface Berth {
 }

 /** Whether a vessel drawing `draft` metres can sit in the berth at the next tide. */
-export async function fits(berth: Berth, draft: number, station = "harbour-east") {
+export async function fits(berth: Berth, draft: number, station = "harbour-east", clearance = 0.5) {
   const tides = await tidesFor(station, new Date());
-  const next = nextTide(tides);
-  if (!next) return false;
-  return berth.depth + next.height >= draft;
+  const low = tides.filter((t) => t.kind === "low").sort((a, b) => a.height - b.height)[0];
+  if (!low) return false;
+  // A vessel stays through the low water, so that is the depth that counts.
+  return berth.depth + low.height >= draft + clearance;
 }

 export function free(berths: Berth[]): Berth[] {
-  return berths.filter((b) => !b.vessel);
+  return berths.filter((b) => !b.vessel).sort((a, b) => b.depth - a.depth);
 }
EOF
cat > src/routes/arrivals.ts <<'EOF'
import { fits, free, type Berth } from "./berths";

/** The deepest free berth a vessel fits, or none. */
export async function assign(berths: Berth[], draft: number) {
  for (const b of free(berths)) {
    if (await fits(b, draft)) return b;
  }
}
EOF

g worktree add -q -b fog-warnings "$D/wt/tidewater-fog"
sed -i '' 's|// Tide tables for the harbour|// Tide tables and fog warnings for the harbour|' "$D/wt/tidewater-fog/src/lib/tides.ts"
g worktree add -q -b pilot-boats "$D/wt/tidewater-pilots"
cat > "$D/wt/tidewater-pilots/src/routes/pilots.ts" <<'EOF'
import type { Berth } from "./berths";

/** Pilot boats on call, nearest first. */
export function onCall(berths: Berth[], from: number) {
  return berths.filter((b) => b.vessel?.startsWith("pilot")).sort((a, b) => Math.abs(a.depth - from) - Math.abs(b.depth - from));
}
EOF

mkdir -p "$D/lantern/src"; cd "$D/lantern"
cat > Cargo.toml <<'EOF'
[package]
name = "lantern"
version = "0.1.0"
edition = "2024"
EOF
cat > src/main.rs <<'EOF'
//! A harbour light that keeps its own schedule.

use std::time::Duration;

/// How a light flashes: on for `on`, then dark for `off`.
pub struct Pattern {
    pub on: Duration,
    pub off: Duration,
}

impl Pattern {
    pub fn period(&self) -> Duration {
        self.on + self.off
    }
}

fn main() {
    let light = Pattern { on: Duration::from_millis(500), off: Duration::from_millis(2500) };
    println!("one flash every {:?}", light.period());
}
EOF
g init -q && g add -A && g commit -qm "A light and its pattern"
g worktree add -q -b dim-at-dawn "$D/wt/lantern-dawn"
sed -i '' 's|    pub off: Duration,|    pub off: Duration,\
    /// Brightness from 0 to 1, lowered at dawn.\
    pub level: f32,|' "$D/wt/lantern-dawn/src/main.rs"

# The terminal's shell, named zsh so its tab reads zsh: it shows the log and diff, then a plain prompt.
cat > "$D/zd/.zshrc" <<'EOF'
PS1='%F{yellow}tidewater%f $ '
EOF
cat > "$D/bin/zsh" <<EOF
#!/bin/zsh
cd '$D/tidewater'
printf '\e[33mtidewater\e[0m \$ git log --oneline; git diff --stat\n'
git -c color.ui=always log --oneline --decorate; git -c color.ui=always diff --stat
export ZDOTDIR='$D/zd'
exec /bin/zsh -i
EOF
chmod +x "$D/bin/zsh"

# Ina's own state: both projects, tidewater in front with berths.ts open and the terminal below,
# in a 1440 by 900 point window.
mkdir -p "$D/config" "$D/data"
cat > "$D/config/state.json" <<EOF
{
  "projects": ["$D/tidewater", "$D/lantern"],
  "active": "$D/tidewater",
  "sidebar": true, "sidebar_width": 210.0, "panel": true, "panel_height": 220.0,
  "window": { "position": [160, 120], "size": [2880, 1800], "scale": 2.0, "maximized": false, "full_screen": false },
  "open": { "$D/tidewater": [["src/routes/berths.ts"], 0] }
}
EOF

cat <<EOF
Open it with:
  SHELL='$D/bin/zsh' ZDOTDIR='$D/zd' INA_CONFIG_DIR='$D/config' INA_DATA_DIR='$D/data' ./target/debug/ina
Ina rewrites state.json as it goes; run this script again for a fresh copy.
EOF
