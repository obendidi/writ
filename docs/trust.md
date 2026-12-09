# Trust model (v0.1)

Owner: orchestration. To be written with the seal implementation. Must cover: what `writ seal` signs and
how CI verifies it (`ssh-keygen -Y sign/verify`, `allowed_signers`, CODEOWNERS, branch protection); why
agent hooks are a convenience and not a boundary; the OS sandbox per platform; what an implementation
running in the runtime process can still do (in-process tampering, harness detection) and how we detect
or document it; recommended key setups that require human presence (security keys, agent approval
prompts). Ends with the red-team table: attack, closed / detected / open, how.
