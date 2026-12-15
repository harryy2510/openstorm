#!/usr/bin/env bash
# Run only in Actions on an isolated X display with a synthetic project.
set -euo pipefail
scratch=$(mktemp -d)
app=
wm=
cleanup() {
  if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || true; fi
  if [[ -n "$wm" ]]; then kill "$wm" 2>/dev/null || true; fi
  rm -rf "$scratch"
}
trap cleanup EXIT
export XDG_CONFIG_HOME="$scratch/config"
project="$scratch/orbit"
mkdir -p "$XDG_CONFIG_HOME/openstorm" "$project"/{src,tests,docs,tools} workspace-images
printf '%s\n' '{"name":"orbit","private":true}' > "$project/package.json"
printf '%s\n' '# Orbit' > "$project/README.md"
printf '%s\n' '{"compilerOptions":{"strict":true}}' > "$project/tsconfig.json"
printf '%s\n' 'export * from "./schedule";' > "$project/src/index.ts"
printf '%s\n' 'body { margin: 0; }' > "$project/src/app.css"
printf '%s\n' 'export const version = "1.0";' > "$project/src/version.ts"
printf '%s\n' 'node_modules/' > "$project/.gitignore"
printf '%s\n' 'export default {};' > "$project/vite.config.ts"
cat > "$project/src/schedule.ts" <<'TS'
export interface Flight {
  id: string;
  departure: Date;
  destination: string;
}

export function departures(flights: Flight[], now = new Date()) {
  return flights
    .filter(flight => flight.departure > now)
    .sort((a, b) => a.departure.getTime() - b.departure.getTime());
}

export function label(flight: Flight): string {
  const { id, destination } = flight;
  return `${id} to ${destination}`;
}
TS
openbox >"$scratch/wm.log" 2>&1 &
wm=$!
sleep 1
for theme in dark light; do
  printf 'theme = "%s"\n' "$theme" > "$XDG_CONFIG_HOME/openstorm/preferences.toml"
  target/debug/openstorm "$project" &
  app=$!
  id=$(timeout 30 xdotool search --sync --onlyvisible --name '^orbit$' | head -1)
  xdotool windowactivate --sync "$id"
  sleep 2
  # The tree starts below a 36px header. Expand src, open three files ending on schedule.ts.
  for y in 72 96 120 144; do
    xdotool mousemove --window "$id" 50 "$y" click 1
    sleep 0.6
  done
  xdotool mousemove --window "$id" 700 480
  sleep 1
  import -window "$id" "workspace-images/$theme.png"
  kill "$app"
  wait "$app" || true
  app=
done
