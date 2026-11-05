// Lambda Test FX: a pass-through with a gain that crashes, hangs or changes
// its latency on command, for Lambda's rack tests (product plan section 04).
//
// Parameters (VST3 IDs follow DPF's internal parameters; find them by name):
// - Gain: linear gain, 0 to 2. The default 1 passes audio unchanged.
// - Crash: set to 1 while audio runs, the next block aborts the worker
//   process.
// - Hang: set to 1 while audio runs, the next block never returns.
//
// Crash and Hang act only on a change after the first block. A host that
// restores the stored value into a new instance (a replacement worker)
// gets a working plug-in.
// - Latency: the reported latency in frames, 0 to 4096. The audio is
//   delayed by the same amount, so the report is true.

#include "DistrhoPlugin.hpp"

#include <chrono>
#include <cstdlib>
#include <thread>

START_NAMESPACE_DISTRHO

static constexpr uint32_t kMaxLatency = 4096;
static constexpr uint32_t kRing = 8192;

class LambdaTestFx : public Plugin {
public:
    enum Parameters { kGain, kCrash, kHang, kLatency, kParameterCount };

    LambdaTestFx() : Plugin(kParameterCount, 0, 0) {}

protected:
    const char* getLabel() const override { return "LambdaTestFx"; }
    const char* getDescription() const override
    {
        return "A pass-through that crashes, hangs or changes its latency on command.";
    }
    const char* getMaker() const override { return "Quanta Systems"; }
    const char* getLicense() const override { return "MIT"; }
    uint32_t getVersion() const override { return d_version(1, 0, 0); }

    void initParameter(uint32_t index, Parameter& parameter) override
    {
        parameter.hints = kParameterIsAutomatable;
        switch (index) {
        case kGain:
            parameter.name = "Gain";
            parameter.symbol = "gain";
            parameter.ranges.def = 1.0f;
            parameter.ranges.min = 0.0f;
            parameter.ranges.max = 2.0f;
            break;
        case kCrash:
            parameter.name = "Crash";
            parameter.symbol = "crash";
            parameter.hints |= kParameterIsBoolean | kParameterIsInteger;
            parameter.ranges.def = 0.0f;
            parameter.ranges.min = 0.0f;
            parameter.ranges.max = 1.0f;
            break;
        case kHang:
            parameter.name = "Hang";
            parameter.symbol = "hang";
            parameter.hints |= kParameterIsBoolean | kParameterIsInteger;
            parameter.ranges.def = 0.0f;
            parameter.ranges.min = 0.0f;
            parameter.ranges.max = 1.0f;
            break;
        case kLatency:
            parameter.name = "Latency";
            parameter.symbol = "latency";
            parameter.unit = "frames";
            parameter.hints |= kParameterIsInteger;
            parameter.ranges.def = 0.0f;
            parameter.ranges.min = 0.0f;
            parameter.ranges.max = float(kMaxLatency);
            break;
        }
    }

    float getParameterValue(uint32_t index) const override
    {
        switch (index) {
        case kGain: return fGain;
        case kCrash: return fCrash ? 1.0f : 0.0f;
        case kHang: return fHang ? 1.0f : 0.0f;
        case kLatency: return float(fLatency);
        }
        return 0.0f;
    }

    void setParameterValue(uint32_t index, float value) override
    {
        switch (index) {
        case kGain: fGain = value; break;
        case kCrash: fCrash = value >= 0.5f && fRan; break;
        case kHang: fHang = value >= 0.5f && fRan; break;
        case kLatency: fWanted = uint32_t(value + 0.5f) > kMaxLatency ? kMaxLatency : uint32_t(value + 0.5f); break;
        }
    }

    void activate() override
    {
        for (uint32_t c = 0; c < 2; ++c)
            for (uint32_t i = 0; i < kRing; ++i)
                fDelay[c][i] = 0.0f;
        fWrite = 0;
        fLatency = fWanted;
        setLatency(fLatency);
    }

    void run(const float** inputs, float** outputs, uint32_t frames) override
    {
        fRan = true;
        if (fCrash)
            std::abort();
        while (fHang)
            std::this_thread::sleep_for(std::chrono::milliseconds(10));
        if (fWanted != fLatency) {
            fLatency = fWanted;
            setLatency(fLatency);
        }
        for (uint32_t i = 0; i < frames; ++i) {
            const uint32_t read = (fWrite + kRing - fLatency) % kRing;
            for (uint32_t c = 0; c < 2; ++c) {
                fDelay[c][fWrite] = inputs[c][i];
                outputs[c][i] = fDelay[c][read] * fGain;
            }
            fWrite = (fWrite + 1) % kRing;
        }
    }

private:
    float fGain = 1.0f;
    volatile bool fRan = false;
    bool fCrash = false;
    volatile bool fHang = false;
    uint32_t fWanted = 0;
    uint32_t fLatency = 0;
    uint32_t fWrite = 0;
    float fDelay[2][kRing] = {};

    DISTRHO_DECLARE_NON_COPYABLE_WITH_LEAK_DETECTOR(LambdaTestFx)
};

Plugin* createPlugin()
{
    return new LambdaTestFx();
}

END_NAMESPACE_DISTRHO
