// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

/// @notice Issues one non-transferable license per purchase and verifies its state.
contract LicenseManager {
    enum State { None, Active, Frozen, Revoked }

    struct License {
        address licensee;
        bytes32 productId;
        uint64 issuedAt;
        State state;
    }

    address public immutable owner;
    address public purchaseManager;
    address public disputeManager;

    mapping(bytes32 => License) public licenses;
    mapping(bytes32 => mapping(address => uint256)) public activeLicenseCounts;

    event LicenseIssued(bytes32 indexed purchaseId, bytes32 indexed productId, address indexed licensee);
    event LicenseStateChanged(bytes32 indexed purchaseId, State state);
    event PurchaseManagerConfigured(address purchaseManager);
    event DisputeManagerConfigured(address disputeManager);

    error ZeroAddress();
    error Unauthorized();
    error AlreadyConfigured();
    error LicenseAlreadyExists();
    error InvalidLicenseState();

    constructor() {
        owner = msg.sender;
    }

    modifier onlyPurchaseManager() {
        if (msg.sender != purchaseManager) revert Unauthorized();
        _;
    }

    modifier onlyDisputeManager() {
        if (msg.sender != disputeManager) revert Unauthorized();
        _;
    }

    function setPurchaseManager(address manager) external {
        if (msg.sender != owner) revert Unauthorized();
        if (manager == address(0)) revert ZeroAddress();
        if (purchaseManager != address(0)) revert AlreadyConfigured();
        purchaseManager = manager;
        emit PurchaseManagerConfigured(manager);
    }

    function setDisputeManager(address manager) external {
        if (msg.sender != owner) revert Unauthorized();
        if (manager == address(0)) revert ZeroAddress();
        if (disputeManager != address(0)) revert AlreadyConfigured();
        disputeManager = manager;
        emit DisputeManagerConfigured(manager);
    }

    function issue(bytes32 purchaseId, bytes32 productId, address licensee) external onlyPurchaseManager {
        if (licensee == address(0)) revert ZeroAddress();
        if (licenses[purchaseId].state != State.None) revert LicenseAlreadyExists();

        licenses[purchaseId] = License({
            licensee: licensee,
            productId: productId,
            issuedAt: uint64(block.timestamp),
            state: State.Active
        });
        activeLicenseCounts[productId][licensee] += 1;
        emit LicenseIssued(purchaseId, productId, licensee);
    }

    function freeze(bytes32 purchaseId) external onlyDisputeManager {
        _changeState(purchaseId, State.Active, State.Frozen);
    }

    function unfreeze(bytes32 purchaseId) external onlyDisputeManager {
        _changeState(purchaseId, State.Frozen, State.Active);
    }

    function revoke(bytes32 purchaseId) external onlyDisputeManager {
        License storage license = licenses[purchaseId];
        if (license.state != State.Active && license.state != State.Frozen) revert InvalidLicenseState();
        if (license.state == State.Active) {
            activeLicenseCounts[license.productId][license.licensee] -= 1;
        }
        license.state = State.Revoked;
        emit LicenseStateChanged(purchaseId, State.Revoked);
    }

    function verifyLicense(
        bytes32 purchaseId,
        address licensee,
        bytes32 productId
    ) external view returns (bool) {
        License memory license = licenses[purchaseId];
        return license.state == State.Active
            && license.licensee == licensee
            && license.productId == productId;
    }

    function hasLicense(bytes32 productId, address licensee) external view returns (bool) {
        return activeLicenseCounts[productId][licensee] > 0;
    }

    function _changeState(bytes32 purchaseId, State expected, State next) private {
        License storage license = licenses[purchaseId];
        if (license.state != expected) revert InvalidLicenseState();
        if (expected == State.Active) {
            activeLicenseCounts[license.productId][license.licensee] -= 1;
        } else if (next == State.Active) {
            activeLicenseCounts[license.productId][license.licensee] += 1;
        }
        license.state = next;
        emit LicenseStateChanged(purchaseId, next);
    }
}
