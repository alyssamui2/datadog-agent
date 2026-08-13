// Unless explicitly stated otherwise all files in this repository are licensed
// under the Apache License Version 2.0.
// This product includes software developed at Datadog (https://www.datadoghq.com/).
// Copyright 2016-present Datadog, Inc.

// Package credentials resolves credentials used by agent installers.
package credentials

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"go.yaml.in/yaml/v2"

	runnerparams "github.com/DataDog/datadog-agent/test/e2e-framework/testing/runner/parameters"
)

// ResolveAPIKeys mirrors the two sources the existing local dev profile reads
// (testing/runner/local_profile.go): E2E_API_KEY/E2E_APP_KEY environment variables
// first, then ~/.test_infra_config.yaml.
func ResolveAPIKeys() (apiKey, appKey string, err error) {
	apiKey = os.Getenv("E2E_API_KEY")
	appKey = os.Getenv("E2E_APP_KEY")
	if apiKey != "" && appKey != "" {
		return apiKey, appKey, nil
	}

	home, err := os.UserHomeDir()
	if err != nil {
		return "", "", err
	}
	data, readErr := os.ReadFile(filepath.Join(home, ".test_infra_config.yaml"))
	if readErr != nil {
		if apiKey == "" {
			return "", "", fmt.Errorf("no E2E_API_KEY set and could not read ~/.test_infra_config.yaml: %w", readErr)
		}
		return apiKey, appKey, nil
	}

	var cfg runnerparams.Config
	if err := yaml.Unmarshal(data, &cfg); err != nil {
		return "", "", err
	}
	if apiKey == "" {
		apiKey = cfg.ConfigParams.Agent.APIKey
	}
	if appKey == "" {
		appKey = cfg.ConfigParams.Agent.APPKey
	}
	if apiKey == "" {
		return "", "", errors.New("no API key found (set E2E_API_KEY or ~/.test_infra_config.yaml configParams.agent.apiKey)")
	}
	return apiKey, appKey, nil
}
