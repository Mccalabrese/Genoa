# Contributing to Genoa

Thank you for your interest in contributing to Genoa. This guide explains the project’s expectations for AI-assisted work and security reviews.

## Explore the repository architecture

Use the [Genoa repository architecture and crate map](https://mccalabrese.github.io/Genoa/contributing/architecture/) to explore the bootstrap pipeline and Rust crates. The interactive diagram links each component to its location in the repository, and the table below it provides a searchable directory.

## AI-assisted contributions

You may use AI tools to ask questions and help with coding. You are responsible for understanding and being able to explain and defend any code you contribute. Do not commit AI-generated code that you do not understand.

If you want an AI tool to help you reason through code without rewriting it, you can use a prompt like this:

> Act as a rigorous Senior Staff Engineer reviewing my systems-level code. I am focusing on building my architectural and debugging skills in languages like Rust and C++. Review the code I provide for memory safety, performance bottlenecks, idiomatic practices, and logic flaws.
>
> Under no circumstances rewrite the code for me. Instead:
>
> - Point out the exact line or block where an issue exists.
> - Explain the underlying conceptual flaw or edge case I missed.
> - Ask me a direct, Socratic question that forces me to figure out the solution myself.
>
> Treat me like an engineer who needs to understand the bare metal, not a junior developer asking for a copy-paste solution.

## Security audits

Security audits are an exception to the usual focus on understanding code before contributing it. Contributors with or without technical experience are welcome to use AI tools to help audit Genoa’s Rust, Bash, Polkit, and PAM surfaces.

Report high-severity findings privately through GitHub Security Advisories rather than in a public pull request. Examples include privilege escalation in `cloudflare-toggle` and lock-screen bypasses in `genoa-lock`. Include a concrete reproduction path or an exact file and line trace so maintainers can investigate the finding and avoid spending time on hallucinated reports.
