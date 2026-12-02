#pragma once

/// @file
/// detail::OwnerRef, the owner parameter of the constructors of the cycle ports; included by
/// hypha/cycle_port.h.

namespace hypha {

class Cycle;

namespace detail {

/// @brief A port's owner, a Cycle. A port gets `*this` while its node is being declared; when
/// one member is ill-formed, clang drops the node's bases and a `Cycle&` parameter fails for
/// every port. This one casts any reference, so only the real error is reported.
class OwnerRef
{
  public:
    template <typename Owner>
    OwnerRef(Owner& owner) noexcept : cycle_(static_cast<Cycle&>(owner))
    {
    }

    operator Cycle&() const noexcept
    {
        return cycle_;
    }

  private:
    Cycle& cycle_;
};

}  // namespace detail

}  // namespace hypha
