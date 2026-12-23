# Security

Please report a vulnerability privately with **Report a vulnerability** on the repository's Security tab, not in a public issue. Include the version, the system and the steps to reproduce it. Do not attach private data.

Examples are a crafted repository that makes rdv write outside its directory, crash or use unlimited memory, and any way to lose committed data without a message.

Fixes go into the latest version.

rdv does not encrypt repositories, and it does not protect against someone who can write to them. Bytes that you delete from a file stay in its history.
