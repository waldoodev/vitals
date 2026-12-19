# A PowerShell script that asks a question in the background.
Write-Output "the report for December already exists"
$answer = Read-Host "Overwrite it? [y/N]"
Write-Output "answer: $answer"
