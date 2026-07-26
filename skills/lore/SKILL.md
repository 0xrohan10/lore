---
name: lore
description: Retrieve cross-project engineering standards from lore. Use when making architecture, code-style, testing, or deployment decisions, and when the user asks to consult their wiki.
---

# Lore

Use a retrieval funnel: excerpts discover; full documents govern.

## Retrieve Guidance

1. Turn the decision into a focused query, such as `rust error boundaries` or `react component API design`. This step is complete when the query names both a domain or technology and the decision or constraint.
2. Run `lore context "<query>"`. Review every returned title, slug, kind, domain, tags, path, score, and excerpt. Refine a broad or weak query once with more concrete terms. This step is complete when relevant slugs are identified or both focused searches return no applicable guidance. In the no-match case, report that result and proceed with project-local guidance.
3. Run `lore show <slug>` for each document that may govern the decision. This step is complete when every candidate you intend to rely on has been read in full.
4. Reconcile the candidates. Treat principles as decision constraints, recipes as execution guidance, and document content as authoritative over search score. This step is complete when the documents are compatible or the user has resolved every conflict between them.
5. Apply the guidance that fits the current project and name each governing slug in the work summary. This step is complete when the work and summary agree with every governing document.

## Retrieval Boundaries

- Re-query when the task crosses into a new domain; one search does not cover an entire multi-domain task.
- When the `lore` command is unavailable, report the missing setup and proceed using project-local guidance.

## Completion

Lore retrieval is complete when every decision that triggered this skill is backed by fully read lore or by a focused no-match result.
