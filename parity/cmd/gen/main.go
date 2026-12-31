package main

import (
	"flag"
	"maps"
	"os"
	"slices"
)

func sortedKeys[V any](m map[string]V) []string { return slices.Sorted(maps.Keys(m)) }

type generator struct {
	name string
	fn   func(*Area)
}

var generators []generator

func main() {
	dir := flag.String("out", "vectors", "output directory")
	bench := flag.String("bench", "", "write the benchmark inputs to this directory and exit")
	flag.Parse()
	if *bench != "" {
		withRandom("bench", func() { writeBenchData(*bench) })
		return
	}
	must(0, os.MkdirAll(*dir, 0o755))
	for _, g := range generators {
		if flag.NArg() > 0 && !slices.Contains(flag.Args(), g.name) {
			continue
		}
		area := &Area{name: g.name}
		withRandom("area:"+g.name, func() { g.fn(area) })
		area.write(*dir)
	}
}
