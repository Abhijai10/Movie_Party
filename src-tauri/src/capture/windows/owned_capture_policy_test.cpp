// Actual portable source-policy regression, not a Windows-capture test.
#include "owned_capture_policy.hpp"
#include <cassert>
#include <cstdio>
using namespace owned_capture;
int main() {
    const auto own = Identity{1, 1, 8, 8, true, true};
    assert(exact_owned(own));
    assert(!exact_owned({1, 2, 8, 8, true, true}));
    assert(!exact_owned({1, 1, 8, 9, true, true}));
    assert(!exact_owned({1, 1, 8, 8, false, true}));
    assert(!exact_owned({1, 1, 8, 8, true, false}));
    assert(!exact_owned({0, 0, 8, 8, true, true}));
    std::puts("PASS exact fixture identity, PID, class/cookie, visible window only");

    Gate denied;
    assert(!denied.begin(false, true, {640, 360}, 0));
    assert(!denied.begin(true, true, {640, 360}, 1));
    Gate foreign;
    assert(!foreign.begin(true, false, {640, 360}, 0));
    Gate oversized;
    assert(!oversized.begin(true, true, {801, 600}, 0));
    assert(!bounded({-1, 600}));
    std::puts("PASS consent required, one attempt, closed size bounds");

    Gate expired;
    assert(expired.begin(true, true, {640, 360}, 100));
    assert(expired.tick(true, true, 1599));
    assert(!expired.tick(true, true, 1600));
    assert(!expired.active());
    assert(!expired.begin(true, true, {640, 360}, 1601));
    std::puts("PASS no-frame deadline and no silent reacquisition");

    Gate active;
    assert(active.begin(true, true, {640, 360}, 10));
    assert(active.frame({640, 360}, 50));
    assert(!active.frame({640, 360}, 50)); // stale source timestamp
    assert(active.active());
    active.presented(1200);
    assert(active.tick(true, true, 2699));
    assert(!active.frame({641, 360}, 51));
    assert(!active.active());
    std::puts("PASS fresh surface, stale timestamp drop, size change retires");

    Gate hidden;
    assert(hidden.begin(true, true, {640, 360}, 10));
    assert(!hidden.tick(true, false, 11));
    Gate lost;
    assert(lost.begin(true, true, {640, 360}, 10));
    assert(!lost.tick(false, true, 11));
    Gate max;
    assert(max.begin(true, true, {640, 360}, 10));
    max.presented(29999);
    assert(!max.tick(true, true, 30010));
    std::puts("PASS hidden/lost source, hard 30-second cap regardless of frames");
}
