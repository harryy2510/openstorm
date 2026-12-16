# Check the Mac job from agent-scripts so even a skipped archive suite is caught.
require 'yaml'

steps = YAML.safe_load_file('.github/workflows/ci.yml').fetch('jobs').fetch('macos').fetch('steps')
commands = steps.map { |step| step.fetch('run', '') }

def unique_step(commands, fragment)
  matches = commands.each_index.select { |i| commands[i].include?(fragment) }
  abort "Expected one step running #{fragment}" unless matches.size == 1
  matches.first
end

package = unique_step(commands, 'bash scripts/release/package-macos.sh')
projects = unique_step(commands, 'storm-perf projects ')
suite = unique_step(commands, 'scripts/release/test-tsgolint.py')
smoke = unique_step(commands, 'scripts/release/test-packaged-lint.py')
abort 'Run packaged Problems after archive checks' unless suite < smoke
abort 'Package the ZIP before the five-project workload' unless package < projects
abort 'Expected an unconditional package step' if steps[package].key?('if')
abort 'Missing package step ID' unless steps[package]['id'] == 'package'

commands.each_with_index do |command, i|
  if command.include?('target/release/storm-perf ') && i >= suite
    abort "Archive checks must follow #{steps[i]['name']}"
  end
end

guard = %q(${{ !cancelled() && steps.package.outcome == 'success' }})
abort 'Check every successful package even after perf failure' unless steps[suite]['if'] == guard
abort 'Archive failures must fail CI' if steps[suite]['continue-on-error']
unless commands[suite] == 'python3 scripts/release/test-tsgolint.py dist/OpenStorm-macos-arm64.zip'
  abort 'Run the full archive and rejection suite on the packaged ZIP'
end

abort 'Exercise Problems even after a gate or archive failure' unless steps[smoke]['if'] == guard
abort 'Problems failures must fail CI' if steps[smoke]['continue-on-error']
unless commands[smoke] == 'python3 scripts/release/test-packaged-lint.py dist/OpenStorm-macos-arm64.zip'
  abort 'Run both Problems cases on the packaged ZIP'
end

%w[perf-report macos-binaries].each do |name|
  uploads = steps.select do |step|
    step['uses'].to_s.start_with?('actions/upload-artifact@') && step.dig('with', 'name') == name
  end
  abort "Upload #{name} even on failure" unless uploads.size == 1 && uploads.first['if'] == 'always()'
end
