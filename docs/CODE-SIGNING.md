# Code signing squadprob.exe

Windows Defender's behaviour model scores unsigned exes much harder than signed ones (see #135).
CI can sign `squadprob.exe` with **Azure Artifact Signing** (formerly Trusted Signing). Signing
stays off until the repository variables below exist, so builds keep working without it.

## Why Azure Artifact Signing

- Basic tier includes 5,000 signatures a month (it launched at about US$10 a month; check
  https://azure.microsoft.com/pricing/details/artifact-signing/), no hardware token, certificates renewed for you.
- The signature chains to a Microsoft root that SmartScreen and Defender trust, and reputation
  builds up on the publisher identity rather than per certificate.
- Identity validation for individuals has only been open in some countries (the USA and Canada at
  launch); check the sign-up page for yours. Validation takes a few days.
- SignPath Foundation (free for open source) is the alternative, but it requires an OSI-approved
  licence and the repo is currently `UNLICENSED`, so it doesn't qualify as is.

## One-time setup (Adrian)

1. Azure portal: create an **Artifact Signing account** (Basic) in a region, e.g. East US.
   Note its endpoint, e.g. `https://eus.codesigning.azure.net/`.
2. In the account, **Identity validation** → New → Individual (or Organisation). Wait for approval.
3. **Certificate profiles** → New → Public Trust, using that validation.
4. Microsoft Entra ID → App registrations → New (e.g. `squadprob-ci`). Under *Certificates &
   secrets* → *Federated credentials* add GitHub Actions: org `adriandelicdesouza`, repo `squadprob`,
   entity *Tag* with pattern `v*` (add one for the branch too if branch builds should be signed).
5. On the signing account → Access control (IAM) → add role **Artifact Signing Certificate Profile
   Signer** for that app registration.
6. GitHub → repo Settings → Secrets and variables → Actions:
   - Secrets: `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`
   - Variables: `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE`

The next tag build signs both exes, and the "Check version info" step prints the signature status.

## Checking a download

Each release lists the SHA-256 checksums in its description. In PowerShell:

    Get-FileHash .\squadprob.exe -Algorithm SHA256
    Get-AuthenticodeSignature .\squadprob.exe
