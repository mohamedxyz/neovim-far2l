# nf: run nfar, then go to the folder it was left in.
function nf {
    # A failing nfar must not stop us before we have followed it.
    $PSNativeCommandUseErrorActionPreference = $false
    $nfar = @(Get-Command -Name nfar -CommandType Application -ErrorAction Stop)[0]
    $tmp = [System.IO.Path]::GetTempFileName()
    try {
        & $nfar --cd-file $tmp @args
        $dir = [System.IO.File]::ReadAllText($tmp, [System.Text.Encoding]::UTF8)
        if ($dir -and (Test-Path -LiteralPath $dir -PathType Container) -and
            $dir -cne (Get-Location).ProviderPath) {
            Set-Location -LiteralPath $dir
        }
    } finally {
        Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
    }
}
