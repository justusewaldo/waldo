# Logins and terms

Read on 2026-12-27. Not legal advice.

Waldo starts the `claude` or `agy` you installed and signed in to, unmodified. He never reads, stores, or passes a login token. He removes API keys from the run, so your plan pays. A Waldo license, free or paid, includes no AI: you pay its maker.

## Anthropic: not settled

No page we found names an app like Waldo. Your account could be affected.

[Against](https://code.claude.com/docs/en/legal-and-compliance):

> Anthropic does not permit third-party developers to offer Claude.ai login into their own applications, or to route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users.

The [Consumer Terms](https://www.anthropic.com/legal/consumer-terms) also bar access "through automated or non-human means", except with an API key or where Anthropic permits it.

For, on the first page. The rule does not

> prevent an end user from signing in to the unmodified Claude Code binary with their own Claude subscription

That page sets conditions for products that run Claude Code, and asks their makers to accept its [Commercial Terms](https://www.anthropic.com/legal/commercial-terms). One condition is not to restrict any way to sign in. Removing API keys may break it. Waldo is a paid product for business, so these conditions matter more.

They can act without notice:

> Anthropic reserves the right to take measures to enforce these restrictions and may do so without prior notice.

## Google: allowed

[Section 6](https://antigravity.google/terms) permits "running the unmodified Antigravity harness through its supported interfaces", and names "using the Antigravity CLI in headless mode". It forbids using the login "directly within third-party software", and "sharing, pooling, or reselling" a plan. It makes no difference between free and paid software. Breaking the terms "may result in suspension of your Antigravity access".

## At a business

- **Claude Team, Enterprise, or an API key:** the Commercial Terms apply. The rule against routing requests names Free, Pro, Max, and Ultra plans, and not these two. That is not a yes. An API key is the way Anthropic names for products.
- **A personal Claude plan:** the doubt above stays, and your account is the one at risk.
- **Antigravity through Gemini for business or Google Cloud:** the terms your administrator accepted apply, and not the ones quoted here. Ask them.
- **A personal Antigravity account:** Google may read what you send, and asks you not to submit "confidential information".

## What you can do instead

- Use an API key: `waldo key claude -` asks for it. Its account is billed. Anthropic tells developers to do this.
- Use Antigravity: `waldo use gemini`.
- Use Waldo from inside Claude Code: `waldo connect claude`. We found no page that clears this either.
