# Memória do jbb em release no Linux

A referência usa o commit `0f4d749`, Rust 1.99.1 e `cargo build --release --locked -p jbb-app`. O ambiente foi Linux x86-64 com Wayland e AMD RADV Renoir. O Rune apresentou o primeiro frame por CPU e passou a apresentar por wgpu/Vulkan na mesma GPU em todas as rodadas.

## Medições

Os valores são medianas, com mínimo e máximo entre parênteses. O pico de RSS vem de `VmHWM`. A coleta de PSS usa amostras de `smaps_rollup` a cada 25 ms. O valor estabilizado de cada rodada é a mediana do último segundo, entre 3 e 4 s após o sinal do primeiro frame. CPU é a soma do tempo de usuário e de sistema do processo durante a rodada.

| Cenário | Rodadas | Pico de RSS (MiB) | RSS estável (MiB) | Pico de PSS (MiB) | PSS estável (MiB) | Primeiro frame (ms) | CPU (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Login sem credenciais | 6 | 106,4 (105,9–130,9) | 106,4 (105,9–129,4) | 84,2 (83,7–107,2) | 84,2 (83,7–107,2) | 21,2 (19,5–30,5) | 80 (80–210) |
| Demo | 5 | 110,8 (110,6–111,2) | 110,8 (110,6–110,9) | 88,6 (88,3–88,9) | 88,4 (88,3–88,7) | 34,1 (29,6–151,4) | 110 (100–210) |
| Carga sintética | 5 | 121,4 (121,3–121,6) | 121,4 (121,3–121,6) | 99,2 (98,8–99,2) | 99,2 (98,8–99,2) | 297,3 (92,1–470,5) | 340 (150–360) |

A primeira rodada de login começou com o cache de shaders Mesa vazio. As seguintes reutilizaram esse cache e cada rodada começou com configuração, dados e cache do aplicativo vazios.

Demo e carga sintética usaram um build release instrumentado, com a janela nativa e dados em memória. A carga reuniu 2.100 entradas em sete listas e cerca de 290 cartões detalhados. Cada rodada enviou oito comandos de abertura e busca. O aceite pelo IPC levou 0,40 ms (0,18–0,42) na demo e 0,45 ms (0,38–0,56) na carga. A medição de interação termina no aceite do comando pelo processo. O único tempo visual medido foi o primeiro frame.

## Ensaios de redução

- **Descoberta de drivers Vulkan.** Com `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/radeon_icd.x86_64.json`, o RSS estável caiu de 106,4 para 99,5 MiB (6,5%) e o PSS de 83,9 para 77,4 MiB. O ensaio alternou cinco rodadas por variante com o mesmo binário e cache aquecido. A mediana de CPU foi de 80 para 70 ms. O primeiro frame foi de 20,8 para 21,5 ms na mediana e de 21,9 para 98,8 ms no máximo. A seleção depende de um manifesto de driver específico da instalação.
- **Arenas da glibc.** Com `MALLOC_ARENA_MAX=2`, o RSS estável caiu 0,3% no mesmo ensaio alternado. Os intervalos de RSS se sobrepuseram.
- **Blocos do wgpu.** Blocos de 4 a 8 MiB mudaram o RSS estável em menos de 0,06% no login, na demo e na carga sintética. Cada comparação alternou cinco rodadas por variante no mesmo build release instrumentado. Os intervalos de RSS se sobrepuseram nos três cenários.

No controle de login com cache aquecido, os maiores mapeamentos de RSS foram `libLLVM-15.so.1` (41,6 MiB), o ELF do `jbb` (26,6 MiB), alocações anônimas (8,4 MiB) e `libvulkan_radeon.so` (6,3 MiB). O driver Radeon medido declara `libLLVM-15.so.1` como dependência direta. A meta de reduzir o RSS de login em 20× corresponde a cerca de 5,3 MiB. Os ensaios ficaram como diagnóstico.

## Reproduzir o login

Em um checkout de `0f4d749`, compile com as [dependências Linux do projeto](../README.md#compilar). Execute a coleta na sessão Wayland com `WAYLAND_DISPLAY` e `XDG_RUNTIME_DIR` definidos. O script abre seis processos em sequência, cada um com seu próprio socket IPC e diretórios temporários.

```sh
cargo build --release --locked -p jbb-app

python3 - target/release/jbb <<'PY'
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


binary = Path(sys.argv[1]).resolve(strict=True)
clock_ticks = os.sysconf("SC_CLK_TCK")

with TemporaryDirectory(prefix="jbb-mem-", dir="/tmp") as temporary:
    root = Path(temporary)
    results = []
    for index in range(6):
        run = root / str(index)
        ready = run / "ready"
        runtime = run / "runtime"
        ready.mkdir(parents=True)
        runtime.mkdir(mode=0o700)

        env = os.environ.copy()
        for key in ("JIRA_SITE", "JIRA_EMAIL", "JIRA_API_TOKEN", "WAYLAND_SOCKET"):
            env.pop(key, None)
        env["WAYLAND_DISPLAY"] = str(Path(env["XDG_RUNTIME_DIR"]) / env["WAYLAND_DISPLAY"])
        env.update(
            XDG_RUNTIME_DIR=str(runtime),
            XDG_CONFIG_HOME=str(run / "config"),
            XDG_DATA_HOME=str(run / "data"),
            XDG_CACHE_HOME=str(run / "cache"),
            MESA_SHADER_CACHE_DIR=str(root / "shaders"),
            RUNE_DIRS_ROOT=str(run / "dirs"),
            RUNE_CREDENTIALS="memory",
            RUNE_READY_DIR=str(ready),
            RUNE_GPU_LOG="1",
        )

        with (run / "jbb.log").open("w+") as log:
            started = time.monotonic()
            started_ns = time.time_ns()
            proc = subprocess.Popen([binary], env=env, stdout=log, stderr=log)
            proc_dir = Path("/proc") / str(proc.pid)
            first_frame = None
            samples = []
            try:
                deadline = started + 12
                while (now := time.monotonic()) < deadline:
                    if proc.poll() is not None:
                        raise RuntimeError(f"jbb saiu com código {proc.returncode}")
                    if first_frame is None and (signal := next(ready.iterdir(), None)):
                        first_frame = started + (signal.stat().st_mtime_ns - started_ns) / 1e9
                        deadline = first_frame + 4
                    memory = {}
                    for filename in ("smaps_rollup", "status"):
                        for line in (proc_dir / filename).read_text().splitlines():
                            key, _, value = line.partition(":")
                            if key in ("Rss", "Pss", "VmHWM"):
                                memory[key] = int(value.split()[0])
                    stat = (proc_dir / "stat").read_text().rsplit(")", 1)[1].split()
                    cpu = (int(stat[11]) + int(stat[12])) * 1000 / clock_ticks
                    samples.append((now, memory["VmHWM"], memory["Rss"], memory["Pss"], cpu))
                    time.sleep(max(0, 0.025 - (time.monotonic() - now)))

                if first_frame is None:
                    raise RuntimeError("jbb abriu sem sinalizar o primeiro frame")
                stable = [sample for sample in samples if sample[0] >= first_frame + 3]
                results.append((
                    max(sample[1] for sample in samples) / 1024,
                    median(sample[2] for sample in stable) / 1024,
                    max(sample[3] for sample in samples) / 1024,
                    median(sample[3] for sample in stable) / 1024,
                    (first_frame - started) * 1000,
                    samples[-1][4],
                ))
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
                log.seek(0)
                print(log.read(), end="")

    labels = (
        "Pico de RSS (MiB)", "RSS estável (MiB)", "Pico de PSS (MiB)",
        "PSS estável (MiB)", "Primeiro frame (ms)", "CPU total (ms)",
    )
    for label, values in zip(labels, zip(*results)):
        print(f"{label} = {median(values):.2f} ({min(values):.2f}–{max(values):.2f})")
PY
```
