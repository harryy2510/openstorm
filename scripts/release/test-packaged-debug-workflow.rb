# Detect skipped or optional ZIP coverage independently of the macOS job.
require 'yaml'

steps = YAML.safe_load_file('.github/workflows/ci.yml').fetch('jobs').fetch('macos').fetch('steps')
commands = steps.map { |step| step.fetch('run', '') }
package = steps.index { |step| step['id'] == 'package' }
timed = commands.rindex { |command| command.include?('target/release/storm-perf ') }
smoke = 'python3 scripts/release/test-packaged-debug.py dist/OpenStorm-macos-arm64.zip'
abort 'Run packaged_debug once on the release ZIP' unless commands.count(smoke) == 1
index = commands.index(smoke)
abort 'Keep packaged_debug after all timed sessions' unless package < timed && timed < index
abort 'Debug smoke must fail CI on errors' if steps[index]['continue-on-error']
guard = %q(${{ !cancelled() && steps.package.outcome == 'success' }})
abort 'Check the ZIP on main and PRs even after a perf failure' unless steps[index]['if'] == guard
