//go:build !ts_omit_logtail || !ts_omit_peerapiserver || !ts_omit_clientupdate

package main

// Without the tags in build.ps1 the program would have parts that send logs and take connections.
var _ = buildItWithBuildPs1
