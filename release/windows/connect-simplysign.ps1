param([switch] $Discover)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../../desktop/package/windows-authenticode.ps1"
. "$PSScriptRoot/simplysign.ps1"
. "$PSScriptRoot/totp.ps1"
Assert-SimplySignRunner

# Remove the inputs before interacting with the client. Do not start a process here.
$account = $env:CERTUM_ACCOUNT
$inputSeed = $env:CERTUM_TOTP_SEED
[Environment]::SetEnvironmentVariable('CERTUM_ACCOUNT', $null)
[Environment]::SetEnvironmentVariable('CERTUM_TOTP_SEED', $null)
if ($Discover -and ($account -or $inputSeed)) { throw 'Discovery must not receive credentials.' }

function Find-LoginControl($Window, [string] $Name, $Type, [int] $ClientId) {
    $id = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty, $Name)
    $elements = $Window.FindAll([Windows.Automation.TreeScope]::Descendants, $id)
    if ($elements.Count -ne 1) { return }
    $element = $elements[0]
    if ($element.Current.ProcessId -eq $ClientId -and $element.Current.ControlType -eq $Type -and
        $element.Current.IsEnabled -and !$element.Current.IsOffscreen) { $element }
}

function Find-SimplySignLogin([string] $Path) {
    $desktop = [Windows.Automation.AutomationElement]::RootElement
    $edit = [Windows.Automation.ControlType]::Edit
    $button = [Windows.Automation.ControlType]::Button
    $forms = @(foreach ($client in Get-Process -Name SimplySignDesktop -ErrorAction SilentlyContinue) {
        if ($client.Path -ne $Path -or $client.SessionId -ne [Diagnostics.Process]::GetCurrentProcess().SessionId) { continue }
        $owner = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty, $client.Id)
        foreach ($window in $desktop.FindAll([Windows.Automation.TreeScope]::Children, $owner)) {
            if ($window.Current.ControlType -ne [Windows.Automation.ControlType]::Window -or $window.Current.IsOffscreen) { continue }
            $user = Find-LoginControl $window 'tUserName' $edit $client.Id
            $code = Find-LoginControl $window 'tPassword' $edit $client.Id
            $submit = Find-LoginControl $window 'bOk' $button $client.Id
            if (!$user -or !$code -or !$submit -or $user.Current.IsPassword -or !$code.Current.IsPassword) { continue }

            $value = [Windows.Automation.ValuePattern]::Pattern
            $invoke = [Windows.Automation.InvokePattern]::Pattern
            $userValue = $null; $codeValue = $null; $submitButton = $null
            if ($user.TryGetCurrentPattern($value, [ref] $userValue) -and !$userValue.Current.IsReadOnly -and
                $code.TryGetCurrentPattern($value, [ref] $codeValue) -and !$codeValue.Current.IsReadOnly -and
                $submit.TryGetCurrentPattern($invoke, [ref] $submitButton)) {
                @{ User = $userValue; Code = $codeValue; Submit = $submitButton }
            }
        }
    })
    if ($forms.Count -eq 1) { $forms[0] }
}

$failure = 'The verified SimplySign login window or controls are unavailable.'
try {
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    $clientPath = Get-SimplySignPath
    Assert-SimplySignClient $clientPath
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        $form = Find-SimplySignLogin $clientPath
        if ($form) { break }
        Start-Sleep -Milliseconds 500
    } while ($deadline.Elapsed.TotalSeconds -lt 30)
    if (!$form) { throw $failure }

    if ($Discover) {
        'SimplySign login controls found. No input sent.'
        return
    }

    $failure = 'The SimplySign inputs are missing or invalid.'
    if (!$account -or !$inputSeed -or $env:WINDOWS_SIGNER_SHA256 -notmatch '\A[A-Fa-f0-9]{64}\z') { throw $failure }
    $seed = Read-TotpSeed $inputSeed
    $inputSeed = $null
    $failure = 'The runner already has a code-signing key.'
    if (@(Get-PrivateCodeSigningCertificates).Count -ne 0) { throw $failure }

    $failure = 'SimplySign did not accept input through its verified controls.'
    $form.User.SetValue($account)
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $remaining = $seed.Period - ($now % $seed.Period)
    if ($remaining -le 5) {
        Start-Sleep -Seconds $remaining
        $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    }
    $form.Code.SetValue((Get-TotpCode $seed $now))
    $form.Submit.Invoke()
    $failure = 'SimplySign did not make the expected code-signing key available in time.'
    $deadline.Restart()
    do {
        $certs = @(Get-PrivateCodeSigningCertificates)
        if ($certs.Count -ne 0) {
            $failure = 'SimplySign exposed a different or additional code-signing key.'
            if ($certs.Count -ne 1 -or (Get-CertHash $certs[0]) -ne $env:WINDOWS_SIGNER_SHA256) { throw $failure }
            'The expected Windows signing key is available.'
            return
        }
        Start-Sleep -Seconds 1
    } while ($deadline.Elapsed.TotalSeconds -lt 60)
    throw $failure
} catch {
    # An exception from the UI provider can contain field data.
    throw $failure
} finally {
    if ($seed) { [Array]::Clear($seed.Key, 0, $seed.Key.Length) }
    $account = $null
    $inputSeed = $null
}
