# Создаёт постоянный ключ подписи apk и показывает, что положить в секреты GitHub.
# Нужна Java (keytool): https://adoptium.net
# Ключ храни у себя: потеряешь — телефоны не смогут обновить Undertone, только поставить заново.
$file = Join-Path (Get-Location) 'undertone-android.jks'
if (Test-Path $file) { throw "$file уже есть" }
$bytes = New-Object byte[] 18
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$pass = [Convert]::ToBase64String($bytes) -replace '[^A-Za-z0-9]', 'x'
& keytool -genkeypair -keystore $file -storepass $pass -keypass $pass -alias undertone -keyalg RSA -keysize 3072 -validity 10000 -dname 'CN=Undertone'
if ($LASTEXITCODE -ne 0) { throw 'keytool упал' }
[Convert]::ToBase64String([IO.File]::ReadAllBytes($file)) | Set-Clipboard
Write-Host ''
Write-Host "Ключ: $file"
Write-Host 'GitHub -> Settings -> Secrets and variables -> Actions -> New repository secret:'
Write-Host '  ANDROID_KEYSTORE          = уже в буфере обмена, просто вставь'
Write-Host "  ANDROID_KEYSTORE_PASSWORD = $pass"
