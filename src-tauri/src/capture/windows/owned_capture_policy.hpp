#pragma once
#include <cstdint>

// The disabled, developer-only Windows fixture never accepts an external
// selection. Its sole lifetime and bounded frame policy are independent of
// the graphics driver and can be exercised without capturing anything.
namespace owned_capture {
struct Dimensions {
    std::int32_t width;
    std::int32_t height;
    bool operator==(const Dimensions&) const = default;
};
constexpr bool bounded(Dimensions value) {
    return value.width >= 1 && value.height >= 1 && value.width <= 800 && value.height <= 600;
}
struct Identity {
    std::uintptr_t expected;
    std::uintptr_t chosen;
    std::uint32_t expected_pid;
    std::uint32_t owner_pid;
    bool exact_class_and_cookie;
    bool alive_and_visible;
};
constexpr bool exact_owned(Identity value) {
    return value.expected != 0 && value.chosen == value.expected
        && value.expected_pid != 0 && value.owner_pid == value.expected_pid
        && value.exact_class_and_cookie && value.alive_and_visible;
}

class Gate {
    bool attempted_{false}, active_{false};
    std::uint64_t started_{0}, last_present_{0};
    std::int64_t last_source_{0};
    Dimensions size_{};
public:
    bool begin(bool consented, bool owner, Dimensions size, std::uint64_t now) {
        if (attempted_) return false;
        attempted_ = true;
        if (!consented || !owner || !bounded(size)) return false;
        size_ = size;
        started_ = last_present_ = now;
        active_ = true;
        return true;
    }
    void retire() { active_ = false; }
    bool active() const { return active_; }
    bool tick(bool owner, bool preview, std::uint64_t now) {
        if (!active_ || !owner || !preview || now < started_ || now < last_present_
            || now - started_ >= 30'000 || now - last_present_ >= 1'500) {
            retire();
            return false;
        }
        return true;
    }
    bool frame(Dimensions size, std::int64_t source) {
        if (!active_ || !(size == size_)) { retire(); return false; }
        if (source <= last_source_) return false;
        last_source_ = source;
        return true;
    }
    void presented(std::uint64_t now) {
        if (active_ && now >= last_present_) last_present_ = now;
    }
};
} // namespace owned_capture
