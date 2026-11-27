// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {DistributionEscrow} from "./DistributionEscrow.sol";
import {LicenseManager} from "./LicenseManager.sol";
import {PurchaseManager} from "./PurchaseManager.sol";

/// @notice Freezes challenged payouts and resolves purchase or seeder disputes.
contract DisputeManager {
    enum State { None, Open, Rejected, Upheld }

    struct Dispute {
        bytes32 purchaseId;
        address seeder;
        address opener;
        bytes32 evidenceHash;
        uint64 openedAt;
        State state;
    }

    PurchaseManager public immutable purchaseManager;
    DistributionEscrow public immutable distributionEscrow;
    LicenseManager public immutable licenseManager;
    address public immutable arbitrator;
    uint64 public immutable disputeWindow;

    uint256 public nextDisputeId = 1;
    mapping(uint256 => Dispute) public disputes;
    mapping(bytes32 => uint256) public activeDisputes;
    mapping(bytes32 => bool) public purchaseResolved;

    event DisputeOpened(
        uint256 indexed disputeId,
        bytes32 indexed purchaseId,
        address indexed seeder,
        address opener,
        bytes32 evidenceHash
    );
    event DisputeResolved(uint256 indexed disputeId, State state, uint256 refunded);

    error ZeroAddress();
    error Unauthorized();
    error PurchaseNotPaid();
    error DisputeWindowClosed();
    error DisputeAlreadyActive();
    error DisputeNotOpen();
    error PurchaseAlreadyResolved();
    error RewardNotFound();

    constructor(
        address purchaseManagerAddress,
        address distributionEscrowAddress,
        address licenseManagerAddress,
        address arbitratorAddress,
        uint64 disputeWindow_
    ) {
        if (
            purchaseManagerAddress == address(0) || distributionEscrowAddress == address(0)
                || licenseManagerAddress == address(0) || arbitratorAddress == address(0)
        ) revert ZeroAddress();
        purchaseManager = PurchaseManager(purchaseManagerAddress);
        distributionEscrow = DistributionEscrow(distributionEscrowAddress);
        licenseManager = LicenseManager(licenseManagerAddress);
        arbitrator = arbitratorAddress;
        disputeWindow = disputeWindow_;
    }

    /// @dev seeder == address(0) opens a purchase dispute; otherwise it challenges that seeder's unpaid reward.
    function openDispute(
        bytes32 purchaseId,
        address seeder,
        bytes32 evidenceHash
    ) external returns (uint256 disputeId) {
        PurchaseManager.Purchase memory purchase = purchaseManager.getPurchase(purchaseId);
        if (purchase.state != PurchaseManager.State.Paid) revert PurchaseNotPaid();
        if (block.timestamp > purchase.paidAt + disputeWindow) revert DisputeWindowClosed();
        if (activeDisputes[purchaseId] != 0) revert DisputeAlreadyActive();
        if (seeder == address(0)) {
            if (purchaseResolved[purchaseId]) revert PurchaseAlreadyResolved();
            if (msg.sender != purchase.buyer && msg.sender != purchase.seller) revert Unauthorized();
        } else {
            if (
                msg.sender != purchase.buyer && msg.sender != purchase.seller && msg.sender != seeder
            ) revert Unauthorized();
            if (distributionEscrow.pendingReward(purchaseId, seeder) == 0) revert RewardNotFound();
        }

        disputeId = nextDisputeId++;
        disputes[disputeId] = Dispute({
            purchaseId: purchaseId,
            seeder: seeder,
            opener: msg.sender,
            evidenceHash: evidenceHash,
            openedAt: uint64(block.timestamp),
            state: State.Open
        });
        activeDisputes[purchaseId] = disputeId;
        distributionEscrow.freezePurchase(purchaseId);
        if (seeder == address(0)) licenseManager.freeze(purchaseId);
        emit DisputeOpened(disputeId, purchaseId, seeder, msg.sender, evidenceHash);
    }

    function resolveDispute(uint256 disputeId, bool uphold) external {
        if (msg.sender != arbitrator) revert Unauthorized();
        Dispute storage dispute = disputes[disputeId];
        if (dispute.state != State.Open) revert DisputeNotOpen();

        PurchaseManager.Purchase memory purchase = purchaseManager.getPurchase(dispute.purchaseId);
        uint256 refunded;
        if (uphold) {
            dispute.state = State.Upheld;
            if (dispute.seeder == address(0)) {
                refunded = distributionEscrow.refundUnspent(dispute.purchaseId, purchase.buyer);
                licenseManager.revoke(dispute.purchaseId);
                purchaseResolved[dispute.purchaseId] = true;
            } else {
                refunded = distributionEscrow.pendingReward(dispute.purchaseId, dispute.seeder);
                distributionEscrow.cancelPendingReward(dispute.purchaseId, dispute.seeder, purchase.buyer);
            }
        } else {
            dispute.state = State.Rejected;
            if (dispute.seeder == address(0)) licenseManager.unfreeze(dispute.purchaseId);
        }
        distributionEscrow.unfreezePurchase(dispute.purchaseId);
        activeDisputes[dispute.purchaseId] = 0;
        emit DisputeResolved(disputeId, dispute.state, refunded);
    }
}
