+++
id = "project-specs"
type = "feature"
title = "Retained project specifications"
status = "implemented"
tags = ["workbench"]
+++
# Retained project specifications

An explicit refresh reads code-adjacent specification files and retains their
complete source, Markdown body, SHA-256 and validation diagnostics with the
thread. Invalid metadata remains visible rather than disappearing from the scan.

Viewers inspect the latest retained snapshot without machine access. Editors
explicitly refresh after files change. Local agent queries use the same retained
snapshot; refresh is the only specification operation that accesses the machine.

A scan that exceeds a documented limit fails without replacing the last complete
snapshot. See [the operator guide](../operations/project-specs.md) for authoring,
limits, tools and HTTP behavior.
