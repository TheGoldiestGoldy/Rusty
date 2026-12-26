# SPDX-License-Identifier: GPL-3.0-or-later

require "yaml"

unpinned = Dir.glob(".github/workflows/*.{yml,yaml}").sort.flat_map do |path|
  jobs = YAML.safe_load_file(path, aliases: true).fetch("jobs")
  uses = jobs.values.flat_map { |job| [job, *job.fetch("steps", [])] }
             .filter_map { |item| item["uses"] }
  uses.filter_map do |reference|
    next if reference.start_with?("./")

    pinned = if reference.start_with?("docker://")
               reference.match?(/@sha256:[0-9a-f]{64}\z/)
             else
               reference.match?(/@[0-9a-f]{40}\z/)
             end
    "#{path}: pin #{reference} to a full commit SHA or image digest" unless pinned
  end
end

abort unpinned.join("\n") unless unpinned.empty?
