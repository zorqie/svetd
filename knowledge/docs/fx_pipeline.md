# SvetD Effects & Modulation Pipeline

This document details the operations of the unified effects engine (`src/engine/fx/`), explaining how parameters are indexed, slot-major ticks are evaluated, and modulations are applied.

---

## 1. Flat Peer Parameter Registry

The engine normalizes all parameters as flat peer registers indexed via `ParamId` (a thin wrapper around a `u32` offset).

```text
Parameter Space (O(1) Vector)
+-------------------------------------------------------------+
| ID  | Parameter Name             | Category | FloatParamPtr |
|-----+----------------------------+----------+---------------|
| 0   | "fixture_1_intensity"      | Fixture  | 0x7f3e0       |
| 1   | "fixture_2_intensity"      | Fixture  | 0x7f3e8       |
| 2   | "fx_sine_amplitude"        | Effect   | 0x7f3f0       |
| 3   | "global_bpm"               | Global   | 0x7f3f8       |
+-------------------------------------------------------------+
```
This design allows global values, effect parameters, and physical DMX attributes to refer to each other natively during tick execution.

---

## 2. Slot-Major Evaluation Loop

Instead of executing calculations fixture-by-fixture, the engine processes modulations **slot-by-slot**.

```mermaid
graph TD
    subgraph Slot 0
        S0[Evaluate Independent Modulators]
        S0 --> P0[Update Global/Effect Params]
    end
    subgraph Slot 1
        S1[Evaluate Dependent Modulators]
        S1 --> P1[Update Fixture Attributes]
    end
    P0 -->|Inputs| S1
```

### Tick Progression
1. **Historical Capture:** The current frame state is pushed to the history deque (used by the `Follow` effect function to look up delayed source positions).
2. **Sequential Slot Ticks:** For each slot `0..N`:
   - Retrieve all registered `EffectInstance` bindings matching the slot.
   - Run `EffectFn::evaluate()` using time phase, period, and easing profiles.
   - Apply the evaluated float value to the target param using its specified `MathOp` (Add, Subtract, Multiply, Replace) to set the parameter's `fx_val`.
3. **Downstream Dependency Propagation:** Because slot `K` runs strictly after slot `K-1`, any parameter updated in Slot 0 is immediately available as a reference input for expressions evaluated in Slot 1.

---

## 3. Modulation Function Math & Easing

Each `EffectInstance` tracks time phase or beat progression and evaluates one of the following functions:

| Effect Function | Mathematical Logic |
| :--- | :--- |
| `Static` | Outputs a constant value. |
| `Fade` | Linear/eased interpolation from starting value to target value over a set duration. Retired upon completion. |
| `Cycle` | Periodic wave (Sine, Triangle, Sawtooth, Square) scaled between `Min` and `Max` boundary parameters. |
| `Random` | Eased noise interpolation between randomized levels updated at the cycle duration boundary. |
| `Follow` | Loads the history buffer frame at a specified duration delay, optionally multiplies it by a `scale` factor, and offsets the output. |

### Mathematical Application Operators (`MathOp`)
- **Add:** `value = base_val + fx_val`
- **Subtract:** `value = base_val - fx_val`
- **Multiply:** `value = base_val * fx_val`
- **Replace:** `value = fx_val`

---

## 4. Playback HTP Dimmer Scaling

To implement HTP (Highest Takes Precedence) dimmer fader masters, the engine detects when commands modify a `"Dimmer"` parameter originating from an active `Origin::Playback("PBx")`. Instead of writing static values, it automatically registers a `Follow` effect:
- **Source:** The playback's physical fader parameter (`PBx`).
- **MathOp:** `MathOp::Multiply`.
- **Scale:** `1.0 / 255.0` (normalizing the `0..255` fader level to a `0.0..1.0` multiplier).
- **Target:** The fixture's `"Dimmer"` parameter.

This dynamically scales the dimmer level in real-time as the physical fader is moved.
