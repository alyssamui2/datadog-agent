// Unless explicitly stated otherwise all files in this repository are licensed
// under the Apache License Version 2.0.
// This product includes software developed at Datadog (https://www.datadoghq.com/).
// Copyright 2024-present Datadog, Inc.

//go:build linux_bpf && test

package testutil

import (
	"os"
	"slices"

	"github.com/DataDog/datadog-agent/pkg/ebpf/ebpftest"
	"github.com/DataDog/datadog-agent/pkg/ebpf/prebuilt"
)

// SupportedBuildModes returns the build modes supported on the current host
func SupportedBuildModes() []ebpftest.BuildMode {
	modes := []ebpftest.BuildMode{ebpftest.RuntimeCompiled, ebpftest.CORE}
	if !prebuilt.IsDeprecated() || os.Getenv("TEST_PREBUILT_OVERRIDE") == "true" {
		modes = append(modes, ebpftest.Prebuilt)
	}
	// Fentry eligibility is deliberately delegated to ebpftest rather than
	// duplicated here: the gate (kernel floor / deadlock-symbol boundary /
	// TEST_FENTRY_OVERRIDE) is subtle and has regressed before when copied.
	// Note this means "Fentry" selects the fentry *connection tracer* while
	// usm.o still loads as CO-RE — usm.o has no fentry variant and needs none.
	if slices.Contains(ebpftest.SupportedBuildModes(), ebpftest.Fentry) {
		modes = append(modes, ebpftest.Fentry)
	}

	return modes
}
