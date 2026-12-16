#!/bin/bash
set -euo pipefail
fixture=search-fixture-v1
evidence=target/evidence
app=target/${VARIANT:-control}/openstorm
perf=target/release/storm-perf

# Match search_fixture::prepare without opening any project file. A regenerated
# marker or last file would change its identity or timestamps.
identity() {
    local root="target/$1/$fixture"
    stat -f '%d:%i:%m:%c:%z %N' "$root" "$root.ready" "$root/packages/pkg39/src/feature249/Component49999.tsx"
}

case ${1:-} in
    park)
        [[ $3 == true && $4 == "$CACHE_KEY" ]]
        printf '%s %s %s\n' "$2" "$3" "$4" >> "$evidence/restores.txt"
        [[ ! -e target/$2 ]]
        mv target/search-fixture "target/$2"
        git check-ignore -q "target/$2/$fixture"
        [[ -f target/$2/$fixture.ready && -f target/$2/$fixture/packages/pkg39/src/feature249/Component49999.tsx ]]
        identity "$2" > "$evidence/$2-before.txt"
        exit 0
        ;;
    measure)
        export ORDER="$2" BLOCK="$evidence/$2" VARIANT="$3"
        case "$VARIANT" in
            control) revision=$REVISION ;;
            probe) revision=$GITHUB_SHA ;;
            *) exit 1 ;;
        esac
        mkdir -p "$BLOCK/outer" "$BLOCK/first"
        "$perf" run --app "$0" --runs 3 --launches 5 --idle-secs 30 \
            --revision "$revision" --run-id "$GITHUB_RUN_ID" --search-cache "target/${ORDER:0:1}" \
            --out "$BLOCK/outer/report.json" --work "$BLOCK/outer" 2>&1 | tee "$BLOCK/outer.log"
        for tree in "${ORDER:0:1}" "${ORDER:3:1}"; do
            identity "$tree" > "$evidence/$tree-after.txt"
            cmp "$evidence/$tree-before.txt" "$evidence/$tree-after.txt"
        done
        exit 0
        ;;
esac

# The stock harness couples editor and search round counts. Insert slot 1
# after the complete editor lead-in, before the outer picker's 120s handshake.
# Its own harness calls the binary directly, with no wrapper recursion.
case "$OPENSTORM_PERF" in
    search|find_in_files)
        [[ $# == 1 && $1 == "target/${ORDER:0:1}/$fixture" ]]
        if [[ ! -e $BLOCK/order.txt ]]; then
            [[ $OPENSTORM_PERF == search ]]
            first=${ORDER:0:1}
            "$perf" run --app "$app" --search-only --runs 1 --search-cache "target/$first" \
                --work "$BLOCK/first" --out "$BLOCK/first/report.json" > "$BLOCK/first.log" 2>&1
            printf 'search %s\nfind_in_files %s\n' "$first" "$first" > "$BLOCK/order.txt"
        fi
        n=$(wc -l < "$BLOCK/order.txt")
        tree=${ORDER:n/2:1}
        [[ -n $tree ]]
        printf '%s %s\n' "$OPENSTORM_PERF" "$tree" >> "$BLOCK/order.txt"
        set -- "target/$tree/$fixture"
        ;;
esac
exec "$app" "$@"
