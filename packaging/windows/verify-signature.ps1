param([Parameter(Mandatory)][string]$Binary)

$ErrorActionPreference = 'Stop'
$signature = Get-AuthenticodeSignature -LiteralPath $Binary
if ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate) {
    throw "Expected a valid timestamped Authenticode signature on ${Binary}. Status: $($signature.Status)"
}
