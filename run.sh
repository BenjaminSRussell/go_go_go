#!/bin/bash

set -e

BINARY_NAME="${BINARY_NAME:-target/release/gogogoscraper}"

show_help() {
	cat <<EOF
Usage: ./run.sh [COMMAND] [OPTIONS]

Commands:
  crawl     Start a new crawl           (passes OPTIONS to `gogogoscraper crawl`)
  resume    Resume a previous crawl
  export    Export crawl results         (export-sitemap)
  test      Run tests only
  help      Show this help message

Run `$BINARY_NAME crawl --help` for all crawl options.
EOF
}

setup() {
	echo " Building gogogoscraper (release)..."
	cargo build --release || { echo " Failed to build"; exit 1; }
	echo " Build successful"
}

run_tests() {
	echo " Running tests..."
	cargo test --workspace || { echo " Tests failed"; exit 1; }
	echo " All tests passed"
}

main() {
	case "${1:-help}" in
		help)
			show_help
			;;
		test)
			run_tests
			;;
		crawl|resume)
			setup
			"$BINARY_NAME" "$@"
			;;
		export)
			shift
			setup
			"$BINARY_NAME" export-sitemap "$@"
			;;
		*)
			echo " Unknown command: $1"
			show_help
			exit 1
			;;
	esac
}

main "$@"
