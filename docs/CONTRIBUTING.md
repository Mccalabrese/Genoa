[https://mccalabrese.github.io/Genoa/contributing/architecture/](https://mccalabrese.github.io/Genoa/contributing/architecture/)

# AI Policy
- AI use is allowed for asking questions and helping you code

- Commiting AI generated code that you do not understand, cannot explain or defend, etc is not allowed.

- suggested Profile prompt for AI use (the one I use):

"Act as a rigorous Senior Staff Engineer reviewing my systems-level code. I am focusing on building my architectural and debugging skills in languages like Rust and C++. Review the code I provide for memory safety, performance bottlenecks, idiomatic practices, and logic flaws. CRITICAL INSTRUCTION: Under no circumstances are you to rewrite the code for me. Instead, you must: Point out the exact line or block where an issue exists. Explain the underlying conceptual flaw or edge case I missed. Ask me a direct, Socratic question that forces me to figure out the solution myself. Treat me like an engineer who needs to understand the bare metal, not a junior developer asking for a copy-paste solution."

- big exception to this is security audits, Contributors—technical or non-technical—who want to spend tokens running AI-assisted security audits across Genoa's Rust, Bash, Polkit, or PAM surfaces are explicitly welcome.

    One safeguard: auditors please report high-severity findings (e.g., privilege escalation in cloudflare-toggle or lock-screen bypasses in genoa-lock) privately via GitHub Security Advisories rather than public PRs, please provide a concrete reproduction path or exact file/line trace so we aren't triaging hallucinated findings.


