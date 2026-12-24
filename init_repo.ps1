<#
.SYNOPSIS
  Inicializa Nova: comprueba herramientas, instala dependencias, crea el
  repositorio en GitHub con GitHub CLI y hace el primer push.
.EXAMPLE
  .\init_repo.ps1 -RepoName nova-app -Visibility private
#>
param(
  [string]$RepoName = "nova-app",
  [ValidateSet("private", "public")][string]$Visibility = "private"
)

$ErrorActionPreference = "Stop"
Set-Location -Path $PSScriptRoot

function Say([string]$Text) { Write-Host "==> $Text" -ForegroundColor Magenta }

# Los programas externos no lanzan excepciones: se comprueba su código de salida.
function Invoke-Tool([string]$Program, [string[]]$Arguments) {
  & $Program @Arguments
  if ($LASTEXITCODE -ne 0) { throw "'$Program $($Arguments -join ' ')' ha terminado con el código $LASTEXITCODE." }
}

Say "Comprobando herramientas"
foreach ($tool in "git", "gh", "node", "npm", "cargo", "cmake") {
  if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
    throw "Falta '$tool'. Consulta la seccion Requisitos de README.md."
  }
}
& gh auth status *> $null
if ($LASTEXITCODE -ne 0) { throw "Inicia sesion primero con: gh auth login" }

# Con el codigo ya presente solo se completan las carpetas. Si el script se
# ejecuta suelto en una carpeta vacia, parte de la plantilla oficial de Tauri v2.
if (-not (Test-Path "src-tauri/Cargo.toml")) {
  Say "No hay codigo de Nova aqui: creando un proyecto Tauri v2 nuevo"
  $tmp = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
  New-Item -ItemType Directory -Path $tmp | Out-Null
  Push-Location $tmp
  try {
    Invoke-Tool "npm" @("create", "--yes", "tauri-app@latest", "--", "nova", "--template", "react-ts", "--manager", "npm", "--identifier", "com.nova.brain", "--yes")
  } finally { Pop-Location }
  Get-ChildItem -Force (Join-Path $tmp "nova") | Where-Object { -not (Test-Path $_.Name) } | Copy-Item -Destination . -Recurse
  Remove-Item -Recurse -Force $tmp
}
foreach ($dir in "src", "src-tauri/src", "src-tauri/capabilities", "src-tauri/icons", ".github/workflows", "docs") {
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
}

Say "Instalando dependencias de Node"
Invoke-Tool "npm" @("install")

if (-not (Test-Path ".git")) {
  Say "Inicializando Git"
  Invoke-Tool "git" @("init", "-b", "main")
}
Invoke-Tool "git" @("add", "-A")
& git diff --cached --quiet
if ($LASTEXITCODE -ne 0) { Invoke-Tool "git" @("commit", "-m", "Nova: primera version") }
Invoke-Tool "git" @("branch", "-M", "main")

$remotes = @(& git remote)
if ($remotes -contains "origin") {
  Say "El remoto 'origin' ya existe: subiendo cambios"
  Invoke-Tool "git" @("push", "-u", "origin", "main")
} else {
  Say "Creando el repositorio $RepoName ($Visibility) en GitHub"
  Invoke-Tool "gh" @("repo", "create", $RepoName, "--$Visibility", "--source=.", "--remote=origin", "--push")
}

Say "Listo"
Invoke-Tool "gh" @("repo", "view", "--json", "url", "--jq", ".url")
Write-Host "Para publicar instaladores:  git tag v0.1.0; git push origin v0.1.0"
