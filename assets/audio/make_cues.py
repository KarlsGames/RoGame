"""Generate the game's original short sound cues as mono PCM WAV files."""

from math import exp, log10, sin, tau
from pathlib import Path
from random import Random
from struct import pack
import wave

RATE = 44100
PEAK = int(32768 * 10 ** (-3 / 20))
OUT = Path(__file__).with_name("sfx")


def tone(t, hz):
    return sin(tau * hz * t)


def impact(t, hz, decay):
    return 0 if t < 0 else min(1, t / 0.004) * exp(-decay * t) * tone(t, hz)


def metal(t):
    return (tone(t, 2560) + 0.65 * tone(t, 3917) + 0.35 * tone(t, 5473)) * exp(-19 * t)


def write_cue(name, duration, sound):
    rng = Random(3721)
    samples = []
    low = 0.0
    count = round(duration * RATE)
    for i in range(count):
        t = i / RATE
        noise = rng.uniform(-1, 1)
        low += 0.035 * (noise - low)
        fade = min(1, t / 0.005, (count - 1 - i) / (RATE * 0.025))
        samples.append(fade * sound(t, noise, low))
    gain = PEAK / max(map(abs, samples))
    pcm = [round(sample * gain) for sample in samples]
    peak = max(map(abs, pcm))
    assert pcm[0] == pcm[-1] == 0 and peak <= PEAK
    with wave.open(str(OUT / f"{name}.wav"), "wb") as wav:
        wav.setparams((1, 2, RATE, 0, "NONE", "not compressed"))
        wav.writeframes(pack(f"<{count}h", *pcm))
    print(f"{name:12} {count / RATE:.2f} s  {20 * log10(peak / 32768):.3f} dBFS")


def main():
    OUT.mkdir(exist_ok=True)
    write_cue("telegraph", 0.25, lambda t, n, low: metal(t))
    write_cue("dodge", 0.2, lambda t, n, low: (0.32 * n + 4 * low) * sin(tau * t / 0.4) ** 2)
    write_cue("fault_time", 0.9, lambda t, n, low:
              0.8 * tone(t, 30 + 105 * exp(-7 * t)) * exp(-10 * t)
              + impact(t - 0.32, 61, 26) + impact(t - 0.59, 53, 22))
    write_cue("parry", 0.32, lambda t, n, low: metal(t) + n * exp(-95 * t))
    write_cue("hurt", 0.15, lambda t, n, low: (tone(t, 94) + 2 * low) * exp(-30 * t))
    write_cue("prop_break", 0.35, lambda t, n, low:
              (n + 2 * low) * sum(exp(-75 * abs(t - crack)) for crack in (0.01, 0.053, 0.104)))
    write_cue("collapse", 0.9, lambda t, n, low:
              0.45 * n * exp(-55 * t) + 4 * low * exp(-4 * t)
              + impact(t - 0.11, 49, 6) + 0.7 * impact(t - 0.31, 39, 8))
    write_cue("explosion", 0.8, lambda t, n, low:
              0.8 * n * exp(-17 * t) + (5 * low + tone(t, 46)) * exp(-5 * t))
    write_cue("finisher", 0.8, lambda t, n, low:
              impact(t, 68, 8) + 0.5 * impact(t, 102, 14)
              + 0.45 * impact(t - 0.06, 2419, 6) + 0.25 * impact(t - 0.06, 3293, 8))


if __name__ == "__main__":
    main()
